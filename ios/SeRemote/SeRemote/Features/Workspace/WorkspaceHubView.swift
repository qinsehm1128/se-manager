import SwiftUI

// MARK: - Model

struct WorkspaceTool: Identifiable, Equatable, Sendable {
    let id: String
    let title: String
    let detail: String
    let note: String
    let icon: SeIcon
    /// Only a reported count (including zero) is shown on the tile. Fallback
    /// descriptions remain searchable in the command palette.
    var metricIsLoaded = false
    var metric: String? { metricIsLoaded ? detail : nil }
}

struct WorkspaceProject: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let branch: String
    let detail: String
    let hasChanges: Bool
    var path: String = ""
}

enum WorkspaceSection: String, CaseIterable, Identifiable {
    case tools
    case projects

    var id: String { rawValue }

    var label: String {
        switch self {
        case .tools: String(localized: "Tools")
        case .projects: String(localized: "Projects")
        }
    }

    enum Content: Equatable {
        case tools([WorkspaceTool])
        case projects([WorkspaceProject])
    }

    /// Plugins owns a persistent tab and must not also appear as a tool tile.
    func content(tools: [WorkspaceTool], projects: [WorkspaceProject]) -> Content {
        switch self {
        case .tools: .tools(tools.filter { $0.id != ToolDestination.plugins.rawValue })
        case .projects: .projects(projects)
        }
    }
}

// MARK: - Screen

struct WorkspaceHubView: View {
    @Environment(\.sePalette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    var host: String
    var project: String
    var branch: String
    var tools: [WorkspaceTool]
    var projects: [WorkspaceProject]
    /// Nil leaves previews enabled. The shell supplies the active terminal scope.
    var toolScope: ToolScope? = nil

    var onOpenTool: (WorkspaceTool) -> Void = { _ in }
    var onOpenProject: (WorkspaceProject) -> Void = { _ in }
    var onSelectHost: () -> Void = {}
    var onOpenCommand: () -> Void = {}
    var onOpenDrawer: () -> Void = {}
    var onOpenSettings: () -> Void = {}
    var usesSystemChrome = false
    var showsCompactDrawerButton = false

    @State private var section: WorkspaceSection = .tools
    @State private var containerWidth: CGFloat = 0

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if !usesSystemChrome {
                    header
                        .padding(.horizontal, NocturneToolMetrics.gutter)
                        .padding(.top, 8)
                }
                title
                    .padding(.horizontal, NocturneToolMetrics.gutter)
                    .padding(.top, usesSystemChrome ? 6 : 10)
                sectionSwitch
                switch section.content(tools: tools, projects: projects) {
                case .tools(let tiles): toolSection(tiles)
                case .projects(let rows): projectSection(rows)
                }
            }
            .padding(.bottom, 30)
        }
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.width
        } action: { newWidth in
            containerWidth = newWidth
        }
        .scrollIndicators(.hidden)
        .background(SeVelvetBackdrop())
    }

    // MARK: Header

    private var header: some View {
        HStack(spacing: 8) {
            Button(action: onSelectHost) {
                HStack(spacing: 6) {
                    Text(verbatim: host)
                        .font(SeNocturneType.font(11, weight: .medium))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                    SeIconView(icon: .chevron, size: 9, stroke: 1.6, color: palette.inkTertiary)
                }
                .padding(.horizontal, 10)
                .frame(height: 30)
                .background(palette.card, in: RoundedRectangle(cornerRadius: 8))
                .overlay {
                    RoundedRectangle(cornerRadius: 8)
                        .strokeBorder(palette.stroke, lineWidth: 1)
                }
                .seHitTarget()
            }
            .buttonStyle(.plain)
            .accessibilityLabel(String(localized: "Select host"))

            Spacer(minLength: 8)
            Button(action: onOpenCommand) {
                Text("⌘")
                    .font(SeNocturneType.font(13, mono: true))
                    .foregroundStyle(palette.accent)
                    .frame(width: 34, height: 34)
                    .background(palette.card, in: RoundedRectangle(cornerRadius: 8))
                    .overlay {
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(palette.stroke, lineWidth: 1)
                    }
                    .seHitTarget()
            }
            .buttonStyle(.plain)
            .accessibilityLabel(String(localized: "Command palette"))

            if showsCompactDrawerButton {
                SeIconButton(icon: .sidebar, accessibilityLabel: String(localized: "All destinations"), action: onOpenDrawer)
            }
            SeIconButton(icon: .gear, accessibilityLabel: String(localized: "Settings"), action: onOpenSettings)
        }
    }

    // MARK: Title

    private var title: some View {
        VStack(alignment: .leading, spacing: 7) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text("Tools")
                    .font(SeNocturneType.font(33, weight: .semibold))
                    .tracking(-1.4)
                    .foregroundStyle(palette.ink)
                if let toolScope, !toolScope.isEnabled {
                    SeInfoTip(text: toolScope.disabledReason,
                              accessibilityLabel: String(localized: "Tools unavailable"))
                }
                Spacer(minLength: 0)
            }
            if !lede.isEmpty {
                Text(verbatim: lede)
                    .font(SeNocturneType.font(12, weight: .regular))
                    .foregroundStyle(palette.inkSecondary)
                    .lineLimit(2)
            }
        }
    }

    /// Show the project and branch once. Counts belong on the tiles.
    private var lede: String {
        var parts: [String] = []
        if let toolScope, toolScope.isEnabled {
            parts.append(toolScope.projectLabel)
            if let detail = toolScope.scopeDetail, detail != toolScope.projectLabel {
                parts.append(detail)
            }
        } else if !project.isEmpty {
            parts.append(project)
        }
        if !branch.isEmpty { parts.append(branch) }
        return parts.joined(separator: " · ")
    }

    private var tilesEnabled: Bool { toolScope?.isEnabled ?? true }

    // MARK: Section switch

    private var sectionSwitch: some View {
        SeSegmented(
            segments: WorkspaceSection.allCases.map { SeSegment($0.id, $0.label) },
            selection: Binding(get: { section.id }, set: { id in
                if let next = WorkspaceSection(rawValue: id) { section = next }
            }),
            wide: true
        )
        .padding(.horizontal, NocturneToolMetrics.gutter)
        .padding(.top, 10)
    }

    // MARK: Tools

    private func toolSection(_ tools: [WorkspaceTool]) -> some View {
        let columnCount = ShellPresentation.evenGridColumnCount(
            width: Double(containerWidth),
            isRegular: horizontalSizeClass == .regular
        )
        return LazyVGrid(
            columns: Array(repeating: GridItem(.flexible(), spacing: NocturneToolMetrics.cardGap),
                           count: columnCount),
            spacing: NocturneToolMetrics.cardGap
        ) {
            ForEach(tools) { tool in
                toolTile(tool)
            }
        }
        .padding(.horizontal, NocturneToolMetrics.gutter)
        .padding(.top, 12)
    }

    private func toolTile(_ tool: WorkspaceTool) -> some View {
        Button {
            onOpenTool(tool)
        } label: {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 7) {
                    SeIconView(icon: tool.icon, size: 16, stroke: 1.6, color: palette.accent)
                    Text(verbatim: tool.title)
                        .font(SeNocturneType.font(13, weight: .semibold))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .minimumScaleFactor(0.85)
                }
                if let metric = tool.metric {
                    Text(verbatim: metric)
                        .font(SeNocturneType.font(11, mono: true))
                        .foregroundStyle(palette.inkSecondary)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .padding(12)
            .background(palette.card, in: RoundedRectangle(cornerRadius: 14))
            .overlay {
                RoundedRectangle(cornerRadius: 14)
                    .strokeBorder(palette.stroke, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(NocturnePressStyle(reduceMotion: reduceMotion))
        .disabled(!tilesEnabled)
        .opacity(tilesEnabled ? 1 : 0.55)
        .accessibilityElement(children: .combine)
        .accessibilityHint(tilesEnabled ? "" : (toolScope?.disabledReason ?? ""))
    }

    // MARK: Projects

    private func projectSection(_ projects: [WorkspaceProject]) -> some View {
        VStack(spacing: NocturneToolMetrics.cardGap) {
            if projects.isEmpty {
                NocturneEmptyState(
                    systemImage: "folder",
                    title: String(localized: "No projects")
                )
            } else {
                ForEach(projects) { project in
                    NocturneSessionCard(
                        title: project.name,
                        subtitle: NocturneWorkspacePresentation.rowText(branch: project.branch, detail: project.detail),
                        spine: project.hasChanges ? .live : .none,
                        trailingSystemImage: "arrow.right",
                        action: { onOpenProject(project) }
                    )
                }
            }
        }
        .padding(.horizontal, NocturneToolMetrics.gutter)
        .padding(.top, 12)
    }
}

// MARK: - Previews

#Preview("Tools · Night") {
    WorkspaceHubView(
        host: "MacBook Pro",
        project: "Se",
        branch: "main",
        tools: ToolDestination.hubCases.map {
            NocturneWorkspacePresentation.tool($0, snapshot: .init(gitChangedFileCount: 2, scheduledTaskCount: 4))
        },
        projects: [
            WorkspaceProject(id: "p1", name: "Se", branch: "main", detail: "2 changed files", hasChanges: true),
            WorkspaceProject(id: "p2", name: "se-server", branch: "dev", detail: "0 live terminals", hasChanges: false)
        ]
    )
    .seThemeMode(.night)
}

#Preview("Tools · Day") {
    WorkspaceHubView(
        host: "MacBook Pro",
        project: "Se",
        branch: "main",
        tools: ToolDestination.hubCases.map {
            NocturneWorkspacePresentation.tool($0, snapshot: .init())
        },
        projects: []
    )
    .seThemeMode(.day)
}
