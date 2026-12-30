import Foundation
import Testing
@testable import SeRemote

/// Project-first workbench strip: level one groups every live shell by stable
/// project key, level two lists one drilled project's shells.
@Suite("Terminal project strip")
struct TerminalProjectStripTests {
    private func item(
        _ id: String,
        projectID: String? = nil,
        label: String? = nil,
        quickID: String? = nil,
        signal: AgentSignalState = .idle,
        isActive: Bool = false
    ) -> TerminalHubIndex.StripItem {
        TerminalHubIndex.StripItem(
            id: id,
            title: id,
            projectLabel: label,
            hasAgent: signal != .idle,
            agentSignal: signal,
            isActive: isActive,
            projectID: projectID,
            quickID: quickID
        )
    }

    private func summary(_ id: String, projectId: String? = nil, title: String, cwd: String) -> LiveTerminalSummary {
        LiveTerminalSummary(
            id: id,
            shell: "/bin/zsh",
            cwd: cwd,
            pid: 1,
            cols: 80,
            rows: 24,
            terminalScreenEngine: nil,
            conversationId: nil,
            projectId: projectId,
            title: title,
            gitBranch: nil,
            screenObservation: nil
        )
    }

    private func project(_ id: String, _ name: String) throws -> HostProject {
        try JSONDecoder().decode(HostProject.self, from: Data("""
        {"id":"\(id)","name":"\(name)","liveTerminalCount":0,"isArchived":false}
        """.utf8))
    }

    private func quick(
        _ id: String,
        title: String,
        terminals: [String],
        projectId: String? = nil
    ) throws -> QuickTerminalRecordWire {
        let target = projectId.map {
            "{\"kind\":\"project_root\",\"projectId\":\"\($0)\",\"projectRoot\":\"/work/\($0)\"}"
        } ?? "{\"kind\":\"workspace\"}"
        let ids = terminals.map { "\"\($0)\"" }.joined(separator: ",")
        return try JSONDecoder().decode(QuickTerminalRecordWire.self, from: Data("""
        {"schemaVersion":1,"id":"\(id)","title":"\(title)","target":\(target),"cwd":"/work",
         "createdAtUtc":"2026-11-10T00:00:00Z","updatedAtUtc":"2026-11-10T00:00:00Z",
         "terminalIds":[\(ids)],"origin":"created"}
        """.utf8))
    }

    // MARK: - Grouping

    @Test("Same-named projects and same-titled quick terminals stay in separate groups")
    func sameNamesStayApart() {
        let projects = TerminalHubIndex.stripProjects(from: [
            item("a1", projectID: "p-a", label: "portal"),
            item("b1", projectID: "p-b", label: "portal"),
            item("q1", label: "logs", quickID: "q-1"),
            item("q2", label: "logs", quickID: "q-2"),
        ])

        #expect(projects.map(\.id) == ["project:p-a", "project:p-b", "quick:q-1", "quick:q-2"])
        #expect(projects.map(\.title) == ["portal", "portal", "logs", "logs"])
        #expect(projects.map(\.count) == [1, 1, 1, 1])
    }

    @Test("A project's worktree shells stay together while a same-named copy stays apart")
    func worktreesStayTogether() {
        let projects = TerminalHubIndex.stripProjects(from: [
            item("main", projectID: "termul", label: "termul"),
            item("wt", projectID: "termul", label: "termul"),
            item("copy", projectID: "termul-copy", label: "termul"),
        ])

        #expect(projects.count == 2)
        #expect(projects[0].id == "project:termul")
        #expect(projects[0].items.map(\.id) == ["main", "wt"])
        #expect(projects[1].items.map(\.id) == ["copy"])
    }

    @Test("Projects keep first-appearance order and gather non-adjacent shells")
    func firstAppearanceOrder() {
        let projects = TerminalHubIndex.stripProjects(from: [
            item("a", projectID: "p-a", label: "A"),
            item("b", projectID: "p-b", label: "B"),
            item("a2", projectID: "p-a", label: "A"),
        ])

        #expect(projects.map(\.id) == ["project:p-a", "project:p-b"])
        #expect(projects[0].items.map(\.id) == ["a", "a2"])
        #expect(projects[1].items.map(\.id) == ["b"])
    }

    @Test("Quick-owned project shells join their project; project-less quick and plain shells get their own groups")
    func quickAndUngrouped() {
        let projects = TerminalHubIndex.stripProjects(from: [
            item("t-dev", projectID: "termul", label: "termul", quickID: "q-dev"),
            item("t-ws", label: "Scratch", quickID: "q-ws"),
            item("t-home"),
            item("t-home2"),
        ])

        #expect(projects.map(\.id) == ["project:termul", "quick:q-ws", TerminalHubIndex.stripWorkspaceKey])
        #expect(projects.map(\.title) == ["termul", "Scratch", TerminalHubIndex.workspaceName])
        #expect(projects[2].items.map(\.id) == ["t-home", "t-home2"])
    }

    @Test("The index strip carries project and quick ids so chip groups match the hub")
    func indexStripCarriesKeys() throws {
        let index = TerminalHubIndex.make(
            summaries: [
                summary("t-dev", projectId: "termul", title: "pnpm dev", cwd: "~/project/me/termul"),
                summary("t-ws", title: "zsh", cwd: "~/.se/workspaces/scratch"),
            ],
            projects: [try project("termul", "termul")],
            projectGroups: [],
            quickRecords: [
                try quick("q-dev", title: "Se dev", terminals: ["t-dev"], projectId: "termul"),
                try quick("q-ws", title: "Scratch", terminals: ["t-ws"]),
            ],
            lastTerminalID: "t-ws"
        )

        let projects = TerminalHubIndex.stripProjects(from: index.strip(activeTerminalID: "t-ws"))
        #expect(Set(projects.map(\.id)) == ["project:termul", "quick:q-ws"])
        #expect(projects.first(where: { $0.id == "quick:q-ws" })?.isActive == true)
        #expect(projects.first(where: { $0.id == "project:termul" })?.title == "termul")
    }

    @Test("Resolve missing or placeholder project IDs from quick targets, without overriding live projects")
    func quickTargetFallback() throws {
        let index = TerminalHubIndex.make(
            summaries: [
                summary("missing", title: "dev", cwd: "/work/p"),
                summary("alias", projectId: "q", title: "logs", cwd: "/work/p"),
                summary("explicit", projectId: "other", title: "test", cwd: "/work/other"),
                summary("ws", projectId: "scratch", title: "zsh", cwd: "/scratch"),
            ],
            projects: [try project("p", "Portal"), try project("other", "Other")],
            projectGroups: [],
            quickRecords: [
                try quick("q", title: "Se dev", terminals: ["missing", "alias", "explicit"], projectId: "p"),
                try quick("scratch", title: "Scratch", terminals: ["ws"]),
            ]
        )
        let groups = TerminalHubIndex.stripProjects(from: index.strip(activeTerminalID: "missing"))
        #expect(Set(groups.map(\.id)) == ["project:p", "project:other", "quick:scratch"])
        let portal = try #require(groups.first { $0.id == "project:p" })
        #expect(portal.title == "Portal")
        #expect(portal.isActive)
        #expect(Set(portal.items.map(\.id)) == ["missing", "alias"])
        #expect(groups.first { $0.id == "quick:scratch" }?.title == "Scratch")
        #expect(groups.first { $0.id == "project:other" }?.items.map(\.id) == ["explicit"])
    }

    @Test("StripItem's original initializer still builds a chip")
    func legacyInitializer() {
        let legacy = TerminalHubIndex.StripItem(
            id: "t", title: "zsh", projectLabel: nil, hasAgent: false, agentSignal: .doneUnread, isActive: true
        )
        #expect(legacy.projectID == nil)
        #expect(legacy.quickID == nil)
        #expect(TerminalHubIndex.stripProjectKey(legacy) == TerminalHubIndex.stripWorkspaceKey)
    }

    // MARK: - Levels

    @Test("Drilling in shows only that project's shells; back returns to the project list")
    func drillAndBack() {
        let projects = TerminalHubIndex.stripProjects(from: [
            item("a", projectID: "p-a", label: "A"),
            item("b", projectID: "p-b", label: "B"),
            item("c", projectID: "p-b", label: "B"),
        ])

        #expect(TerminalHubIndex.stripLevel(drilledKey: nil, projects: projects) == .projects)

        let level = TerminalHubIndex.stripLevel(drilledKey: "project:p-b", projects: projects)
        #expect(level.drilledProject?.id == "project:p-b")
        #expect(level.drilledProject?.items.map(\.id) == ["b", "c"])

        #expect(TerminalHubIndex.stripLevel(drilledKey: nil, projects: projects) == .projects)
    }

    @Test("The active project is highlighted with its top signal; an external selection never re-drills")
    func activeHighlightAndExternalSelection() {
        let projects = TerminalHubIndex.stripProjects(from: [
            item("a", projectID: "p-a", label: "A", isActive: true),
            item("b", projectID: "p-b", label: "B"),
            item("b2", projectID: "p-b", label: "B", signal: .needsYou),
            item("b3", projectID: "p-b", label: "B", signal: .doneUnread),
        ])

        #expect(projects.map(\.isActive) == [true, false])
        #expect(projects.map(\.highestSignal) == [.idle, .needsYou])
        #expect(projects.map(\.count) == [1, 3])

        // The user drilled into B; the active terminal then moved to A elsewhere.
        let moved = TerminalHubIndex.stripProjects(from: [
            item("a", projectID: "p-a", label: "A", isActive: true),
            item("b", projectID: "p-b", label: "B"),
        ])
        let level = TerminalHubIndex.stripLevel(drilledKey: "project:p-b", projects: moved)
        #expect(level.drilledProject?.id == "project:p-b")
        #expect(level.drilledProject?.isActive == false)
        #expect(moved.map(\.isActive) == [true, false])
    }

    @Test("A drilled project that lost its shells falls back to the list; empty and single-project lists resolve")
    func disappearEmptySingle() {
        let two = TerminalHubIndex.stripProjects(from: [
            item("a", projectID: "p-a", label: "A"),
            item("b", projectID: "p-b", label: "B"),
        ])
        let onlyA = TerminalHubIndex.stripProjects(from: [item("a", projectID: "p-a", label: "A")])

        #expect(TerminalHubIndex.stripLevel(drilledKey: "project:p-b", projects: onlyA) == .projects)
        #expect(TerminalHubIndex.stripLevel(drilledKey: "project:p-b", projects: []) == .projects)
        #expect(TerminalHubIndex.stripLevel(drilledKey: nil, projects: []) == .projects)
        // One project still starts at level one and drills in like any other.
        #expect(TerminalHubIndex.stripLevel(drilledKey: nil, projects: onlyA) == .projects)
        #expect(TerminalHubIndex.stripLevel(drilledKey: "project:p-a", projects: onlyA).drilledProject?.count == 1)
        // A refresh that keeps the project never moves the user.
        #expect(TerminalHubIndex.stripLevel(drilledKey: "project:p-a", projects: two).drilledProject?.id == "project:p-a")
    }
}
