import SwiftUI

/// Shared route content used by the hub stack and the command palette.
///
/// Plugins is deliberately not rendered here: it is a first-class tab with one
/// persistent `WKWebView`, and every entry point selects that tab instead of
/// mounting a second live page.
struct WorkspaceToolDestinationView: View {
    let session: WorkspaceSession
    let destination: ToolDestination
    var onOpenFile: () -> Void = {}

    @ViewBuilder
    var body: some View {
        Group {
            switch destination {
            case .git: GitFeatureView(session: session)
            case .scheduledTasks: ScheduledTasksFeatureView(session: session)
            case .search: SearchFeatureView(session: session, onOpenFile: onOpenFile)
            case .screenText: ScreenFeatureView(session: session)
            case .plugins:
                NocturneEmptyState(
                    systemImage: "puzzlepiece.extension",
                    title: String(localized: "Plugins"),
                    icon: .plugins
                )
                .padding(NocturneToolMetrics.gutter)
            }
        }
        .toolbar(.visible, for: .navigationBar)
    }
}

enum ToolDestination: String, CaseIterable, Identifiable, Hashable {
    case git, scheduledTasks, search, screenText, plugins
    var id: String { rawValue }

    /// All routable tools. WorkspaceSection omits the dedicated Plugins tab
    /// from the grid without removing its command palette destination.
    static var hubCases: [ToolDestination] { allCases }

    var title: String {
        switch self {
        case .git: String(localized: "Git")
        case .scheduledTasks: String(localized: "Scheduled tasks")
        case .search: String(localized: "Search")
        case .screenText: String(localized: "Text snapshot")
        case .plugins: String(localized: "Plugins")
        }
    }
    var icon: SeIcon {
        switch self {
        case .git: .git
        case .scheduledTasks: .clock
        case .search: .search
        case .screenText: .textview
        case .plugins: .plugins
        }
    }
    var detail: String {
        switch self {
        case .git: String(localized: "Read-only changes, diffs and history.")
        case .scheduledTasks: String(localized: "Schedules and run history.")
        case .search: String(localized: "Find text in this workspace.")
        case .screenText: String(localized: "Read a terminal text snapshot.")
        case .plugins: String(localized: "Desktop plugins")
        }
    }
}
