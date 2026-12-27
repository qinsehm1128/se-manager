import SwiftUI

/// The pre-connection home: saved hosts and real open/connection timestamps.
@MainActor
struct HomeView: View {
    @Bindable var store: ConnectionStore
    @Bindable var settings: AppSettings

    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var mode

    @State private var showPairing = false
    @State private var showSettings = false
    @State private var pendingLink: RemoteLink?
    @State private var renamingLink: RemoteLink?
    @State private var renameTitle = ""
    @State private var deletingLink: RemoteLink?
    @State private var actionLink: RemoteLink?
    @State private var activity = ShellPairingActivity()

    private var recentHosts: [RemoteLink] {
        store.savedLinks.sorted { activityDate(for: $0) > activityDate(for: $1) }
    }

    /// A scan that failed, kept so it can be retried without scanning again.
    @State private var failedLink: RemoteLink?

    private func activityDate(for link: RemoteLink) -> Date {
        if let connected = activity.connectedDate(for: link) { return connected }
        if let opened = activity.date(for: link) { return opened }
        return link.createdAt
    }

    var body: some View {
        NavigationStack {
            Group {
                ScrollView(.vertical, showsIndicators: false) {
                    VStack(alignment: .leading, spacing: 0) {
                        pageTop
                        if store.isPairing {
                            ProgressView("Pairing device…")
                                .font(SeNocturneType.font(12))
                                .padding(.horizontal, 22)
                                .padding(.top, 12)
                        }
                        if let error = store.errorMessage {
                            SeErrorBanner(message: error, retry: retryScan)
                                .padding(.horizontal, 18)
                                .padding(.top, 12)
                        }
                        if !store.savedLinks.isEmpty {
                            SeGroupLabel(title: String(localized: "Recent hosts"), count: String(format: "%02d", store.savedLinks.count))
                        }

                        if store.savedLinks.isEmpty {
                            emptyState
                                .padding(.horizontal, 18)
                        } else if sizeClass == .regular {
                            LazyVGrid(
                                columns: Array(repeating: GridItem(.flexible(), spacing: 12), count: 2),
                                spacing: 10
                            ) {
                                ForEach(Array(recentHosts.enumerated()), id: \.element.id) { index, link in
                                    hostRow(index: index, link: link)
                                }
                            }
                            .padding(.horizontal, 18)
                        } else {
                            VStack(spacing: 0) {
                                ForEach(Array(recentHosts.enumerated()), id: \.element.id) { index, link in
                                    hostRow(index: index, link: link)
                                }
                            }
                            .padding(.horizontal, 18)
                        }

                    }
                    .padding(.bottom, 24)
                    .frame(maxWidth: sizeClass == .regular ? 860 : 680)
                    .frame(maxWidth: .infinity)
                }
            }
            .background(SeVelvetBackdrop())
            .foregroundStyle(palette.ink)
            .toolbar {
                if !store.savedLinks.isEmpty {
                    ToolbarItem(placement: DuoToolbarPlacement.pinnedTrailing) {
                        Button(action: pair) { Image(systemName: "qrcode.viewfinder") }
                            .accessibilityLabel(String(localized: "Pair a new host"))
                            .accessibilityIdentifier("home.pair")
                    }
                    .duoVisibilityPriority(.high)
                }

                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        settings.appearance = mode.toggled.appearance
                    } label: {
                        Image(systemName: mode == .night ? "moon" : "sun.max")
                    }
                    .accessibilityLabel(String(localized: "Toggle theme"))
                }
                .duoVisibilityPriority(.low)

                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showSettings = true
                    } label: {
                        Image(systemName: "gearshape")
                    }
                    .accessibilityLabel(String(localized: "Settings"))
                }
                .duoVisibilityPriority(.standard)
            }
            .duoCompressionBehavior(.prefersToolbarItems)
        }
        .onAppear {
            activity.reload()
            consumePairingRequest()
        }
        // The connected screen asks for a scan when retrying cannot help; the
        // home screen owns the pairing sheet, so the request is consumed here.
        .onChange(of: store.pairingRequested) { _, requested in
            if requested { consumePairingRequest() }
        }
        .sheet(isPresented: $showPairing, onDismiss: connectPendingLink) {
            ShellPairingView { link in
                pendingLink = link
                showPairing = false
            }
            .presentationDetents([.large])
            .presentationDragIndicator(.hidden)
        }
        .sheet(isPresented: $showSettings) {
            SettingsView(settings: settings, store: store)
        }
        .alert("Rename", isPresented: Binding(
            get: { renamingLink != nil },
            set: { if !$0 { renamingLink = nil } }
        ), presenting: renamingLink) { link in
            TextField("Name", text: $renameTitle)
            Button("Cancel", role: .cancel) { renamingLink = nil }
            Button("Save") {
                store.rename(link, title: renameTitle)
                renamingLink = nil
            }
            .disabled(renameTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .confirmationDialog("Host actions", isPresented: Binding(
            get: { actionLink != nil },
            set: { if !$0 { actionLink = nil } }
        ), titleVisibility: .visible, presenting: actionLink) { link in
            Button("Open") { actionLink = nil; open(link) }
            Button("Rename") { actionLink = nil; beginRename(link) }
            Button("Remove", role: .destructive) { actionLink = nil; deletingLink = link }
            Button("Cancel", role: .cancel) { actionLink = nil }
        }
        .confirmationDialog("Unpair host?", isPresented: Binding(
            get: { deletingLink != nil },
            set: { if !$0 { deletingLink = nil } }
        ), titleVisibility: .visible, presenting: deletingLink) { link in
            Button("Unpair", role: .destructive) {
                activity.forget(link)
                store.forget(link)
                deletingLink = nil
            }
            Button("Cancel", role: .cancel) { deletingLink = nil }
        } message: { _ in
            Text("This deletes the host and saved access key from this device. Your desktop is not changed.")
        }
        .tint(palette.accent)
    }

    // MARK: - Page

    private func hostRow(index: Int, link: RemoteLink) -> some View {
        SeHostRowView(
            index: String(format: "%02d", index + 1),
            name: link.title,
            meta: meta(for: link),
            latency: nil,
            // Pre-connection there is no active link, so `activeLink == link`
            // is always false here and would paint every saved host offline.
            online: link.isRevoked ? false : nil,
            onTap: { open(link) },
            onMore: { actionLink = link }
        )
        .contextMenu {
            Button("Open") { open(link) }
            Button("Rename") { beginRename(link) }
            Button("Remove", role: .destructive) { deletingLink = link }
        }
    }

    private var pageTop: some View {
        VStack(alignment: .leading, spacing: 4) {
            SeEyebrow(text: today)
            SeDisplayText(text: String(localized: "Hosts"))
        }
        .padding(.horizontal, 18)
        .padding(.top, 4)
    }

    private func pair() {
        failedLink = nil
        store.dismissError()
        showPairing = true
    }

    private var emptyState: some View {
        VStack(spacing: 18) {
            Image(systemName: "server.rack")
                .font(.largeTitle)
                .foregroundStyle(palette.inkSecondary)
                .accessibilityHidden(true)
            Text("No saved hosts yet").font(SeNocturneType.headline)
            SeSolidButton(title: String(localized: "Pair a new host"), icon: .plus, action: pair)
                .frame(maxWidth: 320)
                .accessibilityIdentifier("home.pair")
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 80)
    }

    // MARK: - Data

    private var today: String {
        let formatter = DateFormatter()
        formatter.locale = .current
        formatter.setLocalizedDateFormatFromTemplate("EEEE MMM d")
        return formatter.string(from: .now)
    }

    private func meta(for link: RemoteLink) -> String {
        if link.isRevoked { return String(localized: "Pairing needed") }
        if let date = activity.connectedDate(for: link) {
            return String(localized: "Last connected") + " " + relative(date)
        }
        if let date = activity.date(for: link) {
            return String(localized: "Last opened") + " " + relative(date)
        }
        return String(localized: "Saved") + " " + link.createdAt.formatted(date: .numeric, time: .omitted)
    }

    private func relative(_ date: Date) -> String {
        let formatter = RelativeDateTimeFormatter()
        formatter.locale = .current
        formatter.unitsStyle = .short
        return formatter.localizedString(for: date, relativeTo: .now)
    }

    // MARK: - Actions

    private func beginRename(_ link: RemoteLink) {
        renameTitle = link.title
        renamingLink = link
    }

    private func open(_ link: RemoteLink) {
        // A rescan folds into the saved record it belongs to, so record the open
        // against the record that survives rather than the freshly parsed link.
        failedLink = nil
        let stored = store.connect(link: link)
        activity.recordOpen(stored)
    }

    private func connectPendingLink() {
        guard let link = pendingLink else { store.cancelPairing(); return }
        pendingLink = nil
        connectScanned(link)
    }

    private var retryScan: (() -> Void)? {
        guard let failedLink else { return nil }
        return { connectScanned(failedLink) }
    }

    private func connectScanned(_ link: RemoteLink) {
        failedLink = nil
        store.dismissError()
        Task {
            do {
                let stored = try await store.connectScanned(link)
                activity.recordOpen(stored)
            } catch {
                failedLink = link
                store.errorMessage = error.localizedDescription
            }
        }
    }

    private func consumePairingRequest() {
        guard store.pairingRequested else { return }
        store.pairingRequested = false
        failedLink = nil
        store.dismissError()
        showPairing = true
    }
}
