import Foundation
import SwiftUI
import Testing
import UIKit
@testable import SeRemote

@Suite("Terminal chrome & hub interactions")
@MainActor
struct TerminalChromeInteractionTests {
    // MARK: - Fixtures

    private func makeSession() -> WorkspaceSession {
        WorkspaceSession(
            accessURL: URL(string: "http://127.0.0.1:53290")!,
            bearer: "test"
        )
    }

    private func makePort(_ port: Int, pid: Int = 100) -> HostListeningPort {
        HostListeningPort(
            port: port,
            pid: pid,
            processName: "node",
            cwd: "/repo/me/termul",
            worktreePath: "/repo/me/termul",
            url: "http://127.0.0.1:\(port)",
            protocolName: "http"
        )
    }

    private func makeHubIndex(text: String = "") throws -> TerminalHubIndex {
        let project = try JSONDecoder().decode(
            HostProject.self,
            from: Data(#"{"id":"termul","name":"termul","liveTerminalCount":1,"isArchived":false,"path":"/repo/me/termul"}"#.utf8)
        )
        let idleProject = try JSONDecoder().decode(
            HostProject.self,
            from: Data(#"{"id":"portal","name":"portal","liveTerminalCount":0,"isArchived":false,"path":"/repo/portal"}"#.utf8)
        )
        let groupA = try JSONDecoder().decode(
            HostProjectGroup.self,
            from: Data(#"{"id":"g-se","name":"Se","projectIds":["termul"]}"#.utf8)
        )
        let groupB = try JSONDecoder().decode(
            HostProjectGroup.self,
            from: Data(#"{"id":"g-other","name":"Other","projectIds":["portal"]}"#.utf8)
        )
        let quickIdle = try JSONDecoder().decode(
            QuickTerminalRecordWire.self,
            from: Data(#"{"schemaVersion":1,"id":"q-idle","title":"Logs","target":{"kind":"workspace"},"cwd":"/work","createdAtUtc":"2026-11-10T00:00:00Z","updatedAtUtc":"2026-11-10T00:00:00Z","terminalIds":[],"origin":"created"}"#.utf8)
        )
        let summary = LiveTerminalSummary(
            id: "t1",
            shell: "/bin/zsh",
            cwd: "/repo/me/termul",
            pid: 42,
            cols: 80,
            rows: 24,
            terminalScreenEngine: nil,
            conversationId: nil,
            projectId: "termul",
            title: "pnpm dev",
            gitBranch: "main",
            screenObservation: nil
        )
        return TerminalHubIndex.make(
            summaries: [summary],
            projects: [project, idleProject],
            projectGroups: [groupA, groupB],
            quickRecords: [quickIdle],
            agentTerminalIDs: ["t1"],
            agentSignalsByTerminal: ["t1": .needsYou],
            listeningPorts: [makePort(3000), makePort(5173, pid: 101)],
            lastTerminalID: "t1",
            allowsCreate: true,
            query: .init(text: text)
        )
    }

    private func makeNoopHubActions() -> TerminalHubActions {
        TerminalHubActions(
            openShell: { _ in },
            openQuick: { _ in },
            newTerminal: {},
            newTerminalInProject: { _ in },
            renameQuick: { _ in },
            closeQuick: { _ in },
            deleteQuick: { _ in },
            closeShell: { _ in },
            openPort: { _ in },
            refresh: {}
        )
    }

    private func assertHitTarget<V: View>(_ view: V, label: String) {
        let controller = UIHostingController(rootView: view)
        let size = controller.sizeThatFits(in: CGSize(width: 390, height: 844))
        #expect(
            size.width >= SeSpace.hitTarget,
            "\(label) width \(size.width) must be >= \(SeSpace.hitTarget)"
        )
        #expect(
            size.height >= SeSpace.hitTarget,
            "\(label) height \(size.height) must be >= \(SeSpace.hitTarget)"
        )
    }

    // MARK: - Workbench Deduplication & Disambiguation

    @Test("Panel toggle and floating dock More use distinct icons, identifiers, and labels")
    func workbenchPanelToggleAndDockMoreHaveDistinctIconsAndLabels() {
        #expect(TerminalWorkbenchChromeLayout.panelToggleSystemImage == "slider.horizontal.3")
        #expect(TerminalWorkbenchChromeLayout.dockMoreSystemImage == "ellipsis")
        #expect(TerminalWorkbenchChromeLayout.panelToggleSystemImage != TerminalWorkbenchChromeLayout.dockMoreSystemImage)

        #expect(TerminalWorkbenchChromeLayout.panelToggleAccessibilityLabel == String(localized: "Terminal panel"))
        #expect(TerminalWorkbenchChromeLayout.dockMoreAccessibilityLabel == String(localized: "More actions"))
        #expect(TerminalWorkbenchChromeLayout.panelToggleAccessibilityLabel != TerminalWorkbenchChromeLayout.dockMoreAccessibilityLabel)
        #expect(TerminalWorkbenchChromeLayout.panelToggleAccessibilityLabel != String(localized: "Terminal menu"))
        #expect(TerminalWorkbenchChromeLayout.dockMoreAccessibilityLabel != String(localized: "Terminal menu"))

        #expect(TerminalWorkbenchChromeLayout.panelToggleIdentifier == "terminal-panel-toggle")
        #expect(TerminalWorkbenchChromeLayout.dockMoreIdentifier == "terminal-dock-more")
    }

    @Test("Workbench deduplicates Reload and Switcher across floating dock and system toolbar")
    func workbenchDeduplicatesReloadAndSwitcherAcrossDockAndToolbar() {
        let fullSections = TerminalWorkbenchChromeLayout.dockSections(
            allowsInput: true,
            hasSnapshotReader: true
        )
        let fullActions = fullSections.flatMap { $0 }.map(\.action)
        let fullIdentifiers = Set(fullSections.flatMap { $0 }.map(\.identifier))

        #expect(fullActions == [.keyboard, .snapshotReader, .attach, .more, .collapse])
        #expect(!fullIdentifiers.contains("terminal-open-switcher"))
        #expect(!fullIdentifiers.contains("terminal-reload"))
        #expect(fullSections.allSatisfy { !$0.isEmpty })

        let readOnlySections = TerminalWorkbenchChromeLayout.dockSections(
            allowsInput: false,
            hasSnapshotReader: false
        )
        let readOnlyActions = readOnlySections.flatMap { $0 }.map(\.action)
        #expect(readOnlyActions == [.more, .collapse])
        #expect(readOnlySections.count == 2)
        #expect(readOnlySections.allSatisfy { !$0.isEmpty })

        // Horizontal bars already render the title switcher in `.principal`, so
        // the secondary pinned switcher icon only appears on Duo vertical bars.
        #expect(!TerminalWorkbenchChromeLayout.showsPinnedTrailingSwitcher(duoVerticalEdge: nil, hasSwitcher: true))
        #expect(!TerminalWorkbenchChromeLayout.showsPinnedTrailingSwitcher(duoVerticalEdge: .trailing, hasSwitcher: false))
        #expect(TerminalWorkbenchChromeLayout.showsPinnedTrailingSwitcher(duoVerticalEdge: .trailing, hasSwitcher: true))
        #expect(TerminalWorkbenchChromeLayout.showsPinnedTrailingSwitcher(duoVerticalEdge: .leading, hasSwitcher: true))
    }

    @Test("Tapping New inside the expanded terminal panel collapses the panel immediately")
    func panelNewTerminalCollapsesExpandedPanelImmediately() {
        let session = makeSession()
        let model = TerminalWorkbenchModel(session: session, probesHook: false)
        model.panelExpanded = true

        var spawned = 0
        TerminalWorkbenchChromeLayout.spawnFromPanel(model: model) {
            spawned += 1
        }

        #expect(!model.panelExpanded)
        #expect(spawned == 1)
    }

    // MARK: - 44pt Touch Target Guarantees

    @Test func floatingTitleClearsFirstRowAndSystemToolbarNeedsNoGutter() {
        typealias Chrome = TerminalWorkbenchChrome<EmptyView>
        let bottom = Chrome.titleTopPadding + (SeSpace.hitTarget + Chrome.titleHeight) / 2
        #expect(bottom <= Chrome.topInset)
        #expect(Chrome.topInset == 44)
        #expect(Chrome.topClearance(usesSystemToolbar: true) == 0)
        #expect(TerminalHubIndex.StatusFilter.needsYou.title == String(localized: "Needs you"))
    }

    @Test("Terminal hub controls reserve at least 44x44 points for touch")
    func terminalHubControlsReserveAtLeast44PointsForTouch() throws {
        let session = makeSession()
        let store = TerminalsHubStore()
        var query = TerminalHubIndex.Query(text: "por")
        let index = try makeHubIndex()

        let screen = TerminalsHubScreen(
            session: session,
            store: store,
            hostName: "MacBook Pro",
            hostMeta: "Connected",
            themeIcon: .moon,
            lastTerminalID: "t1",
            allowsCreate: true,
            isRefreshing: false,
            notice: nil,
            query: Binding(get: { query }, set: { query = $0 }),
            onRefresh: {},
            onSelectHost: {},
            onToggleTheme: {},
            onOpenDrawer: {},
            onOpenCommand: {},
            onOpen: { _ in },
            usesSystemChrome: true
        )
        assertHitTarget(screen.needsYouHeaderButton(index), label: "TerminalsHubScreen.needsYouHeaderButton")

        let hubView = TerminalHubView(
            index: index,
            query: Binding(get: { query }, set: { query = $0 }),
            actions: makeNoopHubActions()
        ) {
            EmptyView()
        }

        for filter in [TerminalHubIndex.StatusFilter.all, .needsYou, .running, .idle, .agent] {
            assertHitTarget(hubView.statusChip(filter), label: "TerminalHubView.statusChip(\(filter.rawValue))")
        }
        assertHitTarget(hubView.groupMenu, label: "TerminalHubView.groupMenu")

        let group = try #require(index.groups.first)
        assertHitTarget(hubView.groupHeader(group), label: "TerminalHubView.groupHeader")

        assertHitTarget(
            hubView.compactPortBadge([makePort(3000)], title: "termul"),
            label: "TerminalHubView.compactPortBadge(single)"
        )
        assertHitTarget(
            hubView.compactPortBadge([makePort(3000), makePort(5173, pid: 101)], title: "termul"),
            label: "TerminalHubView.compactPortBadge(multiple)"
        )
        assertHitTarget(hubView.listeningPortsCloseButton, label: "TerminalHubView.listeningPortsCloseButton")
        assertHitTarget(
            hubView.cardPlusButton(projectName: "termul", action: {}),
            label: "TerminalHubView.cardPlusButton"
        )

        let filtered = try makeHubIndex(text: "por")
        let hit = try #require(filtered.projectHits.first)
        assertHitTarget(hubView.projectHitNewButton(hit), label: "TerminalHubView.projectHitNewButton")
        assertHitTarget(hubView.projectHitRunningButton(hit), label: "TerminalHubView.projectHitRunningButton")

        let quick = try #require(index.quick.first)
        assertHitTarget(
            hubView.quickTrailingButton(quick, expanded: false, action: {}),
            label: "TerminalHubView.quickTrailingButton"
        )
        assertHitTarget(hubView.emptyClearFiltersButton, label: "TerminalHubView.emptyClearFiltersButton")
        assertHitTarget(hubView.newTerminalButton, label: "TerminalHubView.newTerminalButton")
        assertHitTarget(hubView.clearSearchButton, label: "TerminalHubView.clearSearchButton")
    }

    @Test("Terminal workbench chrome controls reserve at least 44x44 points for touch")
    func terminalWorkbenchControlsReserveAtLeast44PointsForTouch() async {
        let session = makeSession()
        let model = TerminalWorkbenchModel(session: session, probesHook: false)
        await model.open(
            TerminalOpenRequest(
                attach: .workspace(terminalID: "t1"),
                title: "sh",
                cwd: "/repo",
                projectID: "p1",
                projectName: "Se"
            )
        )

        let chrome = TerminalWorkbenchChrome(
            model: model,
            keyboardVisible: false,
            allowsInput: true,
            isScrolledBack: true,
            canvas: Color.clear,
            onBack: {},
            onFocusKeyboard: {},
            onReload: {},
            onOpenSnapshotReader: {},
            onToggleFit: {},
            onNudgeTextScale: { _ in },
            onSelectTab: { _ in },
            onSpawnTerminal: {},
            onOpenSwitcher: {},
            showsInspectorToggle: true,
            isInspectorOpen: false,
            onToggleInspector: {}
        )

        for item in TerminalWorkbenchChromeLayout.dockSections(allowsInput: true, hasSnapshotReader: true).flatMap({ $0 }) {
            assertHitTarget(chrome.dockActionButton(item, action: {}), label: "dockActionButton(\(item.identifier))")
        }
        assertHitTarget(chrome.jumpToBottomButton, label: "jumpToBottomButton")
        assertHitTarget(chrome.collapsedEdgeHandle, label: "collapsedEdgeHandle")
        assertHitTarget(chrome.errorReloadButton(action: {}), label: "errorReloadButton")
        assertHitTarget(chrome.errorDismissButton(action: {}), label: "errorDismissButton")
        assertHitTarget(chrome.panelCollapseButton, label: "panelCollapseButton")
        assertHitTarget(chrome.panelNewButton, label: "panelNewButton")
        assertHitTarget(chrome.titlePillBackButton, label: "titlePillBackButton")
        assertHitTarget(chrome.titlePillSwitcherButton, label: "titlePillSwitcherButton")
        assertHitTarget(chrome.titlePillPanelButton, label: "titlePillPanelButton")

        let shortStripItem = TerminalHubIndex.StripItem(
            id: "t1",
            title: "sh",
            projectLabel: nil,
            hasAgent: false,
            agentSignal: .idle,
            isActive: true
        )
        assertHitTarget(
            chrome.stripChip(shortStripItem, showsProject: false),
            label: "stripChip(short)"
        )

        let workbenchScreen = TerminalWorkbenchScreen(
            session: session,
            model: model,
            onBack: {},
            onExternalAction: { _ in },
            onOpenSwitcher: {},
            usesSystemToolbar: true
        )
        assertHitTarget(
            workbenchScreen.principalSwitcherButton,
            label: "TerminalWorkbenchScreen.principalSwitcherButton"
        )
    }
}
