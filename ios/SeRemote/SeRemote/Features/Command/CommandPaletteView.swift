import SwiftUI

// MARK: - Model

enum PaletteItemKind: String, CaseIterable, Sendable {
    case session
    case project
    case file
    case command

    var title: String {
        switch self {
        case .session: String(localized: "Session")
        case .project: String(localized: "Project")
        case .file: String(localized: "File")
        case .command: String(localized: "Command")
        }
    }

    var sectionTitle: String {
        switch self {
        case .session: String(localized: "Conversations")
        case .project: String(localized: "Projects")
        case .file: String(localized: "File")
        case .command: String(localized: "Tools")
        }
    }

    var icon: SeIcon {
        switch self {
        case .session: .chat
        case .project: .folder
        case .file: .file
        case .command: .play
        }
    }
}

struct PaletteItem: Identifiable, Equatable, Sendable {
    let id: String
    let kind: PaletteItemKind
    let title: String
    let detail: String
    let shortcut: String
    var status: LiveSessionStatus? = nil

    /// Only a state that needs attention is worth a label.
    var statusText: String? {
        switch status {
        case .needsYou: String(localized: "Waiting for you")
        case .running: String(localized: "Running")
        default: nil
        }
    }
}

// MARK: - Screen

/// One search field for conversations, projects and tools. It covers the
/// workbench instead of pushing a destination.
struct CommandPaletteView: View {
    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var mode

    var items: [PaletteItem]
    var onSelect: (PaletteItem) -> Void = { _ in }
    var onClose: (() -> Void)?

    @State private var localQuery = ""
    private var externalQuery: Binding<String>?
    private var filtersItemsLocally = true
    @FocusState private var isSearchFocused: Bool

    init(items: [PaletteItem], onSelect: @escaping (PaletteItem) -> Void = { _ in }, onClose: (() -> Void)? = nil) {
        self.items = items
        self.onSelect = onSelect
        self.onClose = onClose
    }

    /// Connected callers own filtering so content-search hits are not filtered
    /// again by their file name (the matching text may be inside the file).
    init(items: [PaletteItem], query: Binding<String>, onSelect: @escaping (PaletteItem) -> Void, onClose: (() -> Void)? = nil) {
        self.items = items
        self.externalQuery = query
        self.filtersItemsLocally = false
        self.onSelect = onSelect
        self.onClose = onClose
    }

    private var queryBinding: Binding<String> { externalQuery ?? $localQuery }

    private var filtered: [PaletteItem] {
        guard filtersItemsLocally else { return items }
        let trimmed = queryBinding.wrappedValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return items }
        return items.filter {
            $0.title.localizedCaseInsensitiveContains(trimmed)
                || $0.detail.localizedCaseInsensitiveContains(trimmed)
        }
    }

    var body: some View {
        ZStack(alignment: .top) {
            Color(hex: mode.isNight ? 0x12101A : 0xF4EEF7)
                .opacity(mode.isNight ? 0.84 : 0.88)
                .background(.ultraThinMaterial)
                .ignoresSafeArea()
                .onTapGesture { onClose?() }

            ScrollView(.vertical, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    searchField
                    ForEach(PaletteItemKind.allCases, id: \.rawValue) { kind in
                        let rows = filtered.filter { $0.kind == kind }
                        if !rows.isEmpty {
                            Text(kind.sectionTitle)
                                .font(SeNocturneType.font(8.5, mono: true))
                                .foregroundStyle(palette.inkTertiary)
                                .padding(.top, 16)
                                .padding(.bottom, 6)
                                .padding(.horizontal, 4)
                            ForEach(rows) { item in
                                row(item)
                            }
                        }
                    }
                    if filtered.isEmpty {
                        Text("No matches")
                            .font(SeNocturneType.font(13))
                            .foregroundStyle(palette.inkSecondary)
                            .frame(maxWidth: .infinity)
                            .padding(.top, 36)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 74)
                .padding(.bottom, 96)
            }
        }
        .onAppear { isSearchFocused = true }
    }

    private var searchField: some View {
        HStack(spacing: 9) {
            SeIconView(icon: .search, size: 15, stroke: 1.6, color: palette.inkTertiary)
            TextField("Search conversations, projects or tools", text: queryBinding)
                .font(SeNocturneType.font(13))
                .foregroundStyle(palette.ink)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .focused($isSearchFocused)
                .submitLabel(.search)
            Button {
                onClose?()
            } label: {
                SeIconView(icon: .close, size: 13, stroke: 1.7, color: palette.inkSecondary)
                    .seHitTarget()
            }
            .buttonStyle(.plain)
            .accessibilityLabel(String(localized: "Close command palette"))
        }
        .padding(.leading, 12)
        .frame(height: 46)
        .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(mode.insetStroke, lineWidth: 1)
        }
    }

    private func row(_ item: PaletteItem) -> some View {
        Button {
            onSelect(item)
        } label: {
            HStack(spacing: 10) {
                if item.kind == .session {
                    SeNeedDot(kind: statusDot(item.status), size: 6)
                } else {
                    SeIconView(icon: item.kind.icon, size: 14, stroke: 1.6, color: palette.inkTertiary)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.title)
                        .font(SeNocturneType.font(13))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                    // Two conversations in one folder share a title.
                    if item.kind != .command, !item.detail.isEmpty {
                        Text(item.detail)
                            .font(SeNocturneType.font(10, mono: true))
                            .foregroundStyle(palette.inkTertiary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                Spacer(minLength: 8)
                if let status = item.statusText {
                    Text(status)
                        .font(SeNocturneType.font(10))
                        .foregroundStyle(palette.inkSecondary)
                        .lineLimit(1)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .frame(minHeight: 44)
            .background(Color.clear, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
        }
        .buttonStyle(SePressable())
    }

    private func statusDot(_ status: LiveSessionStatus?) -> SeNeedDot.Kind {
        switch status {
        case .needsYou: .wait
        case .running: .live
        default: .idle
        }
    }
}

#if DEBUG
#Preview("Palette") {
    CommandPaletteView(items: [
        PaletteItem(id: "s1", kind: .session, title: String(localized: "Improve remote reconnect"), detail: "Claude Code · MacBook Pro", shortcut: "", status: .needsYou),
        PaletteItem(id: "f1", kind: .file, title: "TerminalSocket.swift", detail: String(localized: "src/net · 2 hits"), shortcut: String(localized: "2 hits")),
        PaletteItem(id: "c1", kind: .command, title: "swift test --filter Reconnect", detail: String(localized: "Quick action"), shortcut: String(localized: "Quick action"))
    ])
    .seThemeMode(.night)
}
#endif
