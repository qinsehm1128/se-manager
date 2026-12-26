import SwiftUI
import Testing
@testable import SeRemote

@MainActor
struct WorkspaceHubInteractionTests {
    @Test func toolsExcludeThePluginsTabAndNeverAppendProjects() {
        let tools = ToolDestination.allCases.map {
            NocturneWorkspacePresentation.tool($0, snapshot: NocturneWorkspaceSnapshot())
        }
        let project = WorkspaceProject(id: "p", name: "Se", branch: "main", detail: "", hasChanges: false)
        let expected = tools.filter { $0.id != ToolDestination.plugins.rawValue }
        #expect(WorkspaceSection.tools.content(tools: tools, projects: [project]) == .tools(expected))
        #expect(WorkspaceSection.projects.content(tools: tools, projects: [project]) == .projects([project]))
        #expect(WorkspaceSection.projects.content(tools: tools, projects: []) == .projects([]))
    }

    @Test func toolsOnlyShowReportedMetricsIncludingZero() {
        for destination in ToolDestination.hubCases {
            let tool = NocturneWorkspacePresentation.tool(destination, snapshot: NocturneWorkspaceSnapshot())
            #expect(tool.metric == nil)
        }
        let snapshot = NocturneWorkspaceSnapshot(gitChangedFileCount: 0, scheduledTaskCount: 3)
        let git = NocturneWorkspacePresentation.tool(.git, snapshot: snapshot)
        let tasks = NocturneWorkspacePresentation.tool(.scheduledTasks, snapshot: snapshot)
        #expect(git.metric == String(localized: "\(0) changed files"))
        #expect(tasks.metric == String(localized: "\(3) tasks"))
    }

    @Test func compactControlsReserveAtLeast44PointsForTouch() {
        let small = UIHostingController(rootView: Color.clear.frame(width: 18, height: 26).seHitTarget())
        let size = small.sizeThatFits(in: CGSize(width: 100, height: 100))
        #expect(size.width == 44)
        #expect(size.height == 44)
        for wide in [false, true] {
            let control = SeSegmented(segments: [SeSegment("one", "A"), SeSegment("two", "B")],
                                      selection: .constant("one"), wide: wide)
            let host = UIHostingController(rootView: control)
            let size = host.sizeThatFits(in: CGSize(width: 200, height: 100))
            #expect(size.height >= 44)
        }
    }
}
