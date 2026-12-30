import SwiftUI

/// Pure layout and chrome contracts shared by `TerminalWorkbenchChrome` and
/// `TerminalWorkbenchScreen`.
enum TerminalWorkbenchChromeLayout {
    enum DockAction: Equatable, Sendable {
        case keyboard
        case snapshotReader
        case attach
        case more
        case collapse
    }

    struct DockItem: Equatable, Identifiable, Sendable {
        let action: DockAction
        let systemImage: String
        let accessibilityLabel: String
        let identifier: String
        var highlighted = false
        var subtle = false

        var id: String { identifier }
    }

    static let panelToggleSystemImage = "slider.horizontal.3"
    static var panelToggleAccessibilityLabel: String { String(localized: "Terminal panel") }
    static let panelToggleIdentifier = "terminal-panel-toggle"

    static let dockMoreSystemImage = "ellipsis"
    static var dockMoreAccessibilityLabel: String { String(localized: "More actions") }
    static let dockMoreIdentifier = "terminal-dock-more"

    /// Floating thumb-dock sections. Switcher lives in the top bar (or Duo
    /// vertical bar) and Reload lives in `TerminalMoreSheet` (plus contextual
    /// error retry), so neither is duplicated here.
    static func dockSections(allowsInput: Bool, hasSnapshotReader: Bool) -> [[DockItem]] {
        var sections: [[DockItem]] = []
        if allowsInput {
            sections.append([
                DockItem(
                    action: .keyboard,
                    systemImage: "keyboard",
                    accessibilityLabel: String(localized: "Keyboard"),
                    identifier: "terminal-open-keyboard",
                    highlighted: true
                ),
            ])
        }

        var tools: [DockItem] = []
        if hasSnapshotReader {
            tools.append(
                DockItem(
                    action: .snapshotReader,
                    systemImage: "doc.text.viewfinder",
                    accessibilityLabel: String(localized: "Read local snapshot"),
                    identifier: "terminal-snapshot-reader-toggle"
                )
            )
        }
        if allowsInput {
            tools.append(
                DockItem(
                    action: .attach,
                    systemImage: "plus",
                    accessibilityLabel: String(localized: "Attach"),
                    identifier: "terminal-attach"
                )
            )
        }
        tools.append(
            DockItem(
                action: .more,
                systemImage: dockMoreSystemImage,
                accessibilityLabel: dockMoreAccessibilityLabel,
                identifier: dockMoreIdentifier
            )
        )
        sections.append(tools)

        sections.append([
            DockItem(
                action: .collapse,
                systemImage: "chevron.right",
                accessibilityLabel: String(localized: "Collapse quick dock"),
                identifier: "terminal-dock-collapse",
                subtle: true
            ),
        ])
        return sections
    }

    /// Horizontal bars already render the clickable terminal title switcher in
    /// `.principal`; only iPhone Duo's vertical bar needs the separate icon.
    static func showsPinnedTrailingSwitcher(duoVerticalEdge: DuoVerticalEdge?, hasSwitcher: Bool) -> Bool {
        duoVerticalEdge != nil && hasSwitcher
    }

    @MainActor
    static func spawnFromPanel(model: TerminalWorkbenchModel, onSpawn: () -> Void) {
        model.panelExpanded = false
        onSpawn()
    }
}

/// The terminal workbench chrome.
///
/// The terminal fills the surface; every affordance floats above it in the same
/// `ZStack`. The overlay panel, the scrim and the pill never participate in the
/// canvas layout, so presenting the panel cannot reflow the PTY (I2).
struct TerminalWorkbenchChrome<Canvas: View>: View {
    @Bindable var model: TerminalWorkbenchModel
    var keyboardVisible = false
    var allowsInput = true
    var isScrolledBack = false
    var canvas: Canvas
    var onBack: () -> Void
    var onFocusKeyboard: () -> Void
    var onScroll: (TerminalScrollCommand) -> Void = { _ in }
    var onDismissError: (() -> Void)? = nil
    /// Re-load the current terminal from scratch (fresh watch/attach).
    var onReload: (() -> Void)? = nil
    /// Opens the 120fps local snapshot log reader sheet.
    var onOpenSnapshotReader: (() -> Void)? = nil
    var onToggleFit: () -> Void
    var onNudgeTextScale: (Int) -> Void
    var onSelectTab: (String) -> Void
    var onSpawnTerminal: () -> Void
    /// Tapping the title opens the cross-project switcher.
    var onOpenSwitcher: (() -> Void)? = nil
    /// Regular-width collapsible file/agent inspector toggle button.
    var showsInspectorToggle = false
    var isInspectorOpen = false
    var onToggleInspector: (() -> Void)? = nil
    /// When hosted inside a native `NavigationStack` with `.toolbar`, the system
    /// navigation/vertical bar owns Back, Switcher, Files/Inspector, Agent and Menu
    /// actions, so the custom top pill and its 44pt top gutter are omitted.
    var usesSystemToolbar = false
    /// Live shells across every project, for the persistent top strip. Hidden
    /// when fewer than two are listed: a single shell has nothing to switch to.
    var stripItems: [TerminalHubIndex.StripItem] = []
    var onSelectStripItem: (String) -> Void = { _ in }

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var mode
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.duoVerticalEdge) private var duoVerticalEdge
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    @AppStorage("se.terminal.dockCollapsed") private var dockCollapsed = false
    /// Project-first strip: `nil` lists projects; a key lists that project's
    /// shells. Kept here so hiding the strip or a refresh never resets browsing.
    @State private var drilledProjectKey: String?

    /// Fixed top gutter: the first terminal row clears the floating pill.
    static var topInset: CGFloat { 44 }
    static var titleHeight: CGFloat { 40 }
    static var titleTopPadding: CGFloat { (topInset - SeSpace.hitTarget) / 2 }
    static func topClearance(usesSystemToolbar: Bool) -> CGFloat {
        usesSystemToolbar ? 0 : topInset
    }

    private var presentation: TerminalPanelPresentation { model.panelPresentation }

    /// On compact phones, the title owns project/terminal
    /// switching, reclaiming 36pt (~2–3 rows) at the top of the terminal.
    private var showsStrip: Bool {
        horizontalSizeClass == .regular && !keyboardVisible && stripItems.count > 1
    }

    var body: some View {
        let topClearance = Self.topClearance(usesSystemToolbar: usesSystemToolbar)
        ZStack(alignment: .top) {
            VStack(spacing: 0) {
                if topClearance > 0 {
                    Color.clear
                        .frame(height: topClearance)
                        .allowsHitTesting(false)
                }
                if showsStrip {
                    strip
                        .transition(.opacity)
                }
                canvas
            }

            if model.panelExpanded {
                scrim
                panel
                    .padding(.horizontal, 12)
                    .padding(.top, 8)
                    .transition(
                        usesSystemToolbar
                            ? .opacity.combined(with: .scale(scale: 0.97, anchor: .top))
                            : .move(edge: .top).combined(with: .opacity)
                    )
                    .zIndex(2)
            } else if !usesSystemToolbar {
                topRow
                    .padding(.horizontal, 12)
                    .padding(.top, Self.titleTopPadding)
                    .transition(.opacity)
                    .zIndex(1)
            }

            if !model.panelExpanded, let error = model.displayError {
                errorCapsule(error)
                    .padding(.top, chromeTopInset + 8)
                    .zIndex(3)
            }
        }
        .animation(SeNocturneMotion.resolved(SeNocturneMotion.quick, reduceMotion: reduceMotion),
                   value: showsStrip)
        .overlay {
            if !keyboardVisible, !model.panelExpanded {
                GeometryReader { proxy in
                    let divisions = proxy.duoDivisionFrames
                    let bottomPad = DuoFoldCreasePolicy.bottomClearance(
                        containerHeight: proxy.size.height,
                        divisionFrames: divisions
                    )
                    let trailingPad = DuoFoldCreasePolicy.trailingClearance(
                        containerWidth: proxy.size.width,
                        divisionFrames: divisions
                    )
                    let alignment = DuoFoldCreasePolicy.clusterAlignment(
                        verticalBarEdge: duoVerticalEdge,
                        divisionFrames: divisions,
                        containerSize: proxy.size
                    )
                    verticalFloatingDock(trailingPad: trailingPad, bottomPad: bottomPad, alignment: alignment)
                }
                .transition(.opacity.combined(with: .scale(scale: 0.92)))
            }
        }
        .animation(SeNocturneMotion.resolved(SeNocturneMotion.quick, reduceMotion: reduceMotion),
                   value: dockCollapsed)
        .animation(SeNocturneMotion.resolved(SeNocturneMotion.panel, reduceMotion: reduceMotion),
                   value: model.panelExpanded)
    }

    // MARK: - Collapsed chrome

    /// Where floating chrome (the error capsule) starts: the pill gutter when
    /// the custom pill is shown, plus the strip when it is on screen.
    private var chromeTopInset: CGFloat {
        Self.topClearance(usesSystemToolbar: usesSystemToolbar) + (showsStrip ? Self.stripHeight : 0)
    }

    // MARK: - Terminal strip

    /// Fixed strip height so the canvas layout is stable while chips scroll.
    static var stripHeight: CGFloat { 36 }

    /// Project-first, like the desktop: level one lists every project by
    /// stable key (the active one highlighted, with its shell count and top
    /// signal) and a tap only drills in. Level two pins a compact back entry
    /// and shows that project's shells; only a shell chip switches terminals.
    /// The drilled key lives on the chrome, so hiding the strip (keyboard, one
    /// shell) or a refresh never resets the user's browsing, and a project
    /// that lost its shells resolves back to level one by itself.
    private var strip: some View {
        let projects = TerminalHubIndex.stripProjects(from: stripItems)
        let level = TerminalHubIndex.stripLevel(drilledKey: drilledProjectKey, projects: projects)
        return GeometryReader { proxy in
            let trailingPad = DuoFoldCreasePolicy.trailingClearance(
                containerWidth: proxy.size.width,
                divisionFrames: proxy.duoDivisionFrames,
                basePadding: NocturneToolMetrics.gutter
            )
            HStack(spacing: 6) {
                switch level {
                case .projects:
                    stripScroll(leading: NocturneToolMetrics.gutter, trailingPad: trailingPad) {
                        ForEach(projects) { project in
                            stripProjectChip(project)
                        }
                    }
                case let .terminals(project):
                    stripBackButton
                        .padding(.leading, NocturneToolMetrics.gutter)
                    stripScroll(leading: 0, trailingPad: trailingPad) {
                        ForEach(project.items) { item in
                            stripChip(item)
                        }
                    }
                }
            }
        }
        .frame(height: Self.stripHeight)
        .background(palette.terminalCanvas)
        .overlay(alignment: .bottom) {
            Rectangle().fill(mode.hairline).frame(height: 1)
        }
        .animation(SeNocturneMotion.resolved(SeNocturneMotion.quick, reduceMotion: reduceMotion),
                   value: drilledProjectKey)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(verbatim: hubText("Switch terminal")))
    }

    /// One horizontal rail of the fixed 36pt strip, so the canvas never
    /// reflows while chips scroll. The trailing gutter follows the Duo
    /// clearance so the last chip never sits under a vertical bar or crease.
    private func stripScroll<Content: View>(
        leading: CGFloat,
        trailingPad: CGFloat,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) { content() }
                .padding(.leading, leading)
                .padding(.trailing, trailingPad)
                .frame(height: Self.stripHeight)
        }
        .scrollBounceBehavior(.basedOnSize)
    }

    /// Level-two chip: one shell of the drilled project — the only strip
    /// control that switches terminals. `showsProject` keeps the pre-drilldown
    /// call shape (interaction tests); the drilled rail leaves it off.
    func stripChip(_ item: TerminalHubIndex.StripItem, showsProject: Bool = false) -> some View {
        Button {
            guard !item.isActive else { return }
            onSelectStripItem(item.id)
        } label: {
            let title = showsProject ? (item.projectLabel.map { "\($0) · \(item.title)" } ?? item.title) : item.title
            stripChipBody(
                title: title,
                isActive: item.isActive,
                signal: item.agentSignal,
                hasAgent: item.hasAgent
            )
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: item.title))
        .accessibilityValue(Text(verbatim: item.projectLabel ?? ""))
        .accessibilityAddTraits(item.isActive ? .isSelected : [])
    }

    /// Level-one chip: one project by stable key. Highlighted while it holds
    /// the active shell; prints the shell count and the project's top signal
    /// only, so a tap drills in instead of switching.
    private func stripProjectChip(_ project: TerminalHubIndex.StripProject) -> some View {
        Button {
            drilledProjectKey = project.id
        } label: {
            stripChipBody(
                title: project.title,
                isActive: project.isActive,
                signal: project.highestSignal,
                hasAgent: project.items.contains(where: \.hasAgent),
                count: project.count
            )
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: project.title))
        .accessibilityValue(Text(verbatim: "\(project.count)"))
        .accessibilityAddTraits(project.isActive ? .isSelected : [])
    }

    /// Pinned level-two entry back to the project list; it never scrolls away.
    private var stripBackButton: some View {
        Button {
            drilledProjectKey = nil
        } label: {
            HStack(spacing: 3) {
                Image(systemName: "chevron.left")
                    .font(.system(size: 9, weight: .semibold))
                Text(verbatim: TerminalHubIndex.Segment.projects.title)
                    .font(SeNocturneType.font(11, weight: .medium, mono: true))
                    .lineLimit(1)
            }
            .foregroundStyle(palette.inkSecondary)
            .padding(.horizontal, 9)
            .frame(height: 26)
            .background(mode.insetFill, in: Capsule(style: .continuous))
            .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: TerminalHubIndex.Segment.projects.title))
    }

    /// Shared chip look inside the fixed 36pt strip: optional signal, title,
    /// optional shell count, active capsule.
    private func stripChipBody(
        title: String,
        isActive: Bool,
        signal: AgentSignalState,
        hasAgent: Bool,
        count: Int? = nil
    ) -> some View {
        HStack(spacing: 5) {
            if signal != .idle {
                AgentSignalIndicator(signal: signal, style: .compact)
            } else if hasAgent {
                Circle()
                    .fill(palette.inkTertiary.opacity(0.55))
                    .frame(width: 5, height: 5)
            }
            Text(verbatim: title)
                .font(SeNocturneType.font(11, weight: .medium, mono: true))
                .foregroundStyle(isActive ? palette.ink : palette.inkSecondary)
                .lineLimit(1)
                .frame(maxWidth: 160)
            if let count {
                Text(verbatim: "\(count)")
                    .font(SeNocturneType.font(9, weight: .semibold, mono: true))
                    .foregroundStyle(palette.inkTertiary)
            }
        }
        .padding(.horizontal, 9)
        .frame(height: 26)
        .background(
            isActive
                ? AnyShapeStyle(palette.card)
                : AnyShapeStyle(Color.clear),
            in: Capsule(style: .continuous)
        )
        .overlay {
            if isActive {
                Capsule(style: .continuous)
                    .strokeBorder(mode.insetStroke, lineWidth: 1)
            }
        }
        .seHitTarget()
    }

    private var topRow: some View {
        HStack(alignment: .center, spacing: 8) {
            titlePill
            Spacer(minLength: 8)
            if model.agentReady {
                agentChip
            }
            if showsInspectorToggle, let onToggleInspector {
                inspectorToggleButton(action: onToggleInspector)
            }
        }
    }

    private func inspectorToggleButton(action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: "sidebar.trailing")
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(isInspectorOpen ? palette.canvas : palette.ink)
                .frame(width: 36, height: 32)
                .background(
                    isInspectorOpen ? AnyShapeStyle(palette.ink) : AnyShapeStyle(.ultraThinMaterial),
                    in: Capsule(style: .continuous)
                )
                .background(
                    isInspectorOpen ? Color.clear : palette.card.opacity(0.55),
                    in: Capsule(style: .continuous)
                )
                .overlay {
                    Capsule(style: .continuous)
                        .strokeBorder(isInspectorOpen ? palette.ink : mode.insetStroke, lineWidth: 1)
                }
                .contentShape(Capsule(style: .continuous))
                .frame(minWidth: SeSpace.hitTarget, minHeight: SeSpace.hitTarget)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(isInspectorOpen
            ? Text("Hide files panel")
            : Text("Show files panel"))
        .accessibilityAddTraits(isInspectorOpen ? .isSelected : [])
        .accessibilityIdentifier("terminal-inspector-toggle")
    }

    private var titlePill: some View {
        HStack(spacing: 0) {
            titlePillBackButton

            Rectangle()
                .fill(mode.insetStroke)
                .frame(width: 1, height: 18)
                .padding(.horizontal, 2)

            titlePillSwitcherButton

            Text(verbatim: presentation.counter)
                .font(SeNocturneType.font(9, mono: true))
                .foregroundStyle(palette.inkSecondary)
                .padding(.horizontal, 5)
                .frame(height: 18)
                .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                .padding(.leading, 6)

            titlePillPanelButton
        }
        .background {
            Capsule(style: .continuous)
                .fill(.ultraThinMaterial)
                .background(palette.card.opacity(0.55), in: Capsule(style: .continuous))
                .overlay {
                    Capsule(style: .continuous).strokeBorder(mode.insetStroke, lineWidth: 1)
                }
                .frame(height: Self.titleHeight)
        }
        .accessibilityElement(children: .contain)
    }

    var titlePillBackButton: some View {
        Button(action: onBack) {
            Image(systemName: "chevron.left")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(palette.ink)
                .frame(width: 34, height: 40)
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Back"))
    }

    var titlePillSwitcherButton: some View {
        Button {
            onOpenSwitcher?()
        } label: {
            HStack(spacing: 4) {
                Text(verbatim: presentation.title)
                    .font(SeNocturneType.font(13, weight: .medium, mono: true))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .frame(maxWidth: 190, alignment: .leading)
                if onOpenSwitcher != nil {
                    SeIconView(icon: .chevronUpDown, size: 12, stroke: 1.6, color: palette.inkSecondary)
                }
            }
            .padding(.leading, 8)
            .padding(.trailing, 4)
            .frame(height: 40)
            .seHitTarget()
        }
        .buttonStyle(.plain)
        .disabled(onOpenSwitcher == nil)
        .accessibilityLabel(Text(verbatim: presentation.title))
        .accessibilityHint(Text(verbatim: hubText("Switch terminal")))
    }

    var titlePillPanelButton: some View {
        Button {
            model.panelExpanded.toggle()
        } label: {
            Image(systemName: "chevron.down")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 32, height: 40)
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: TerminalWorkbenchChromeLayout.panelToggleAccessibilityLabel))
        .accessibilityIdentifier(TerminalWorkbenchChromeLayout.panelToggleIdentifier)
        .accessibilityAddTraits(model.panelExpanded ? .isSelected : [])
    }

    private var agentChip: some View {
        Button {
            model.present(.agent)
        } label: {
            HStack(spacing: 6) {
                Circle()
                    .fill(palette.live)
                    .frame(width: 6, height: 6)
                Text(verbatim: model.agentName ?? String(localized: "Agent"))
                    .font(SeNocturneType.font(11, weight: .medium))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                if model.agentPermissionCount > 0 {
                    Text(verbatim: "\(model.agentPermissionCount)")
                        .font(SeNocturneType.font(9, weight: .semibold, mono: true))
                        .foregroundStyle(palette.onAccent)
                        .frame(minWidth: 16, minHeight: 16)
                        .background(palette.warning, in: Circle())
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 32)
            .background(.ultraThinMaterial, in: Capsule(style: .continuous))
            .background(palette.card.opacity(0.55), in: Capsule(style: .continuous))
            .overlay {
                Capsule(style: .continuous).strokeBorder(mode.insetStroke, lineWidth: 1)
            }
            .contentShape(Capsule(style: .continuous))
            .frame(minWidth: SeSpace.hitTarget, minHeight: SeSpace.hitTarget)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Agent conversation"))
        .accessibilityValue(Text(model.agentPermissionCount > 0
            ? "\(model.agentPermissionCount) pending"
            : String(localized: "Idle")))
    }

    // MARK: - Overlay panel

    private var scrim: some View {
        Color.black.opacity(mode.isNight ? 0.45 : 0.18)
            .ignoresSafeArea()
            .contentShape(Rectangle())
            .onTapGesture { model.panelExpanded = false }
            .transition(.opacity)
            .accessibilityLabel(Text("Collapse panel"))
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { model.panelExpanded = false }
    }

    private var panel: some View {
        VStack(alignment: .leading, spacing: 0) {
            panelHeader
            if presentation.showsTabs {
                tabRow
            }
            ptyRow
            if let agent = presentation.agent {
                agentRow(agent)
                    .padding(.top, 8)
            }
            actionRow
                .padding(.top, 8)
        }
        .padding(12)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .background(palette.card.opacity(0.86), in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 18, style: .continuous)
                .strokeBorder(mode.insetStroke, lineWidth: 1)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Terminal panel"))
    }

    private var panelHeader: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(verbatim: presentation.title)
                .font(SeNocturneType.font(17, weight: .semibold))
                .foregroundStyle(palette.ink)
                .lineLimit(1)
            if let subtitle = presentation.subtitle, !subtitle.isEmpty {
                Text(verbatim: subtitle)
                    .font(SeNocturneType.font(10, mono: true))
                    .foregroundStyle(palette.inkTertiary)
                    .lineLimit(1)
            }
            Spacer(minLength: 6)
            panelCollapseButton
        }
        .padding(.bottom, 10)
    }

    var panelCollapseButton: some View {
        Button {
            model.panelExpanded = false
        } label: {
            Image(systemName: "chevron.up")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 30, height: 30)
                .background(mode.insetFill, in: Circle())
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Collapse panel"))
    }

    private var tabRow: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                ForEach(presentation.tabs) { tab in
                    let isSelected = tab.id == presentation.activeTabID
                    Button {
                        model.panelExpanded = false
                        onSelectTab(tab.id)
                    } label: {
                        HStack(spacing: 5) {
                            Text(verbatim: "\(tab.index + 1)")
                                .font(SeNocturneType.font(9, mono: true))
                                .foregroundStyle(palette.inkTertiary.opacity(0.7))
                            Text(verbatim: tab.title)
                                .font(SeNocturneType.font(12))
                                .lineLimit(1)
                        }
                        .foregroundStyle(isSelected ? palette.ink : palette.inkTertiary)
                        .padding(.horizontal, 10)
                        .frame(height: 34)
                        .overlay(alignment: .bottom) {
                            if isSelected {
                                Capsule()
                                    .fill(palette.accent)
                                    .frame(height: 2)
                                    .padding(.horizontal, 8)
                            }
                        }
                        .seHitTarget()
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(isSelected ? .isSelected : [])
                }

                panelNewButton
            }
        }
        .overlay(alignment: .bottom) { Rectangle().fill(mode.hairline).frame(height: 1) }
    }

    var panelNewButton: some View {
        Button {
            TerminalWorkbenchChromeLayout.spawnFromPanel(model: model, onSpawn: onSpawnTerminal)
        } label: {
            HStack(spacing: 4) {
                Image(systemName: "plus")
                    .font(.system(size: 10, weight: .semibold))
                Text("New")
                    .font(SeNocturneType.font(11, weight: .medium))
            }
            .foregroundStyle(palette.inkSecondary)
            .padding(.horizontal, 10)
            .frame(height: 30)
            .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .seHitTarget()
        }
        .buttonStyle(.plain)
        .padding(.leading, 6)
        .accessibilityLabel(Text("New terminal"))
    }

    private var ptyRow: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(presentation.pty.isReady ? palette.live : palette.warning)
                .frame(width: 6, height: 6)
            Text(verbatim: presentation.pty.status)
                .font(SeNocturneType.font(11, weight: .medium))
                .foregroundStyle(palette.inkSecondary)
            Text(verbatim: presentation.pty.dimensions)
                .font(SeNocturneType.font(10, mono: true))
                .foregroundStyle(palette.inkTertiary)
            Spacer(minLength: 6)
            if presentation.pty.showsFit {
                panelChip("FIT", isActive: presentation.pty.fitActive, action: onToggleFit)
                    .accessibilityLabel(Text("Fit the terminal to the phone"))
                    .accessibilityValue(Text(presentation.pty.fitActive
                        ? String(localized: "Active")
                        : String(localized: "Idle")))
            }
            Menu {
                Button { onNudgeTextScale(1) } label: {
                    Label(String(localized: "Larger Text"), systemImage: "textformat.size.larger")
                }
                Button { onNudgeTextScale(-1) } label: {
                    Label(String(localized: "Smaller Text"), systemImage: "textformat.size.smaller")
                }
                Button { onNudgeTextScale(0) } label: {
                    Label(String(localized: "Reset Text Size"), systemImage: "arrow.counterclockwise")
                }
            } label: {
                Text(verbatim: presentation.pty.textScaleLabel)
                    .font(SeNocturneType.font(10, weight: .medium, mono: true))
                    .foregroundStyle(palette.inkSecondary)
                    .padding(.horizontal, 8)
                    .frame(height: 28)
                    .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .frame(minWidth: SeSpace.hitTarget, minHeight: SeSpace.hitTarget)
                    .contentShape(Rectangle())
            }
            .accessibilityLabel(Text("Text size"))
        }
        .padding(.top, 10)
    }

    private func panelChip(_ label: String, isActive: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(verbatim: label)
                .font(SeNocturneType.font(10, weight: .medium, mono: true))
                .foregroundStyle(isActive ? palette.canvas : palette.inkSecondary)
                .padding(.horizontal, 8)
                .frame(height: 28)
                .background(isActive ? palette.ink : mode.insetFill,
                            in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                .frame(minWidth: SeSpace.hitTarget, minHeight: SeSpace.hitTarget)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func agentRow(_ agent: TerminalPanelPresentation.AgentRow) -> some View {
        Button {
            model.present(.agent)
        } label: {
            HStack(spacing: 8) {
                Circle().fill(agent.permissionCount > 0 ? palette.warning : palette.live)
                    .frame(width: 7, height: 7)
                Text(verbatim: agent.name)
                    .font(SeNocturneType.font(12, weight: .semibold))
                    .foregroundStyle(palette.ink)
                Text(verbatim: agent.status)
                    .font(SeNocturneType.font(10, mono: true))
                    .foregroundStyle(agent.permissionCount > 0 ? palette.warning : palette.inkTertiary)
                Spacer(minLength: 4)
                Text("Chat")
                    .font(SeNocturneType.font(11, weight: .medium))
                    .foregroundStyle(palette.inkSecondary)
                Image(systemName: "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(palette.inkTertiary)
            }
            .padding(.horizontal, 10)
            .frame(height: 44)
            .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Agent conversation"))
        .accessibilityValue(Text(agent.permissionCount > 0
            ? "\(agent.permissionCount) pending"
            : agent.status))
    }

    private var actionRow: some View {
        HStack(spacing: 8) {
            actionTile(title: String(localized: "Files"), icon: .folder, label: "Files") {
                model.present(.files)
            }
            actionTile(title: String(localized: "More"), icon: .more, label: "More") {
                model.present(.more)
            }
        }
    }

    private func actionTile(
        title: String,
        icon: SeIcon,
        label: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            VStack(spacing: 6) {
                SeIconView(icon: icon, size: 17, stroke: 1.6, color: palette.inkSecondary)
                Text(verbatim: title)
                    .font(SeNocturneType.font(11, weight: .medium))
                    .foregroundStyle(palette.inkSecondary)
            }
            .frame(maxWidth: .infinity, minHeight: 58)
            .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(mode.insetStroke, lineWidth: 1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(label))
    }

    // MARK: - Error & Floating cluster

    private func errorCapsule(_ error: String) -> some View {
        HStack(spacing: 4) {
            Text(error)
                .font(SeNocturneType.font(10.5, weight: .medium))
                .foregroundStyle(palette.ink)
                .lineLimit(2)

            HStack(spacing: 0) {
                if let onReload {
                    errorReloadButton(action: onReload)
                }

                if let onDismissError {
                    errorDismissButton(action: onDismissError)
                }
            }
        }
        .padding(.leading, 12)
        .padding(.trailing, 2)
        .frame(minHeight: SeSpace.hitTarget)
        .background(.ultraThinMaterial, in: Capsule())
        .overlay { Capsule().strokeBorder(palette.danger.opacity(0.5), lineWidth: 1) }
    }

    func errorReloadButton(action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: "arrow.clockwise")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(palette.ink)
                .frame(width: 28, height: 28)
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Reload terminal"))
        .accessibilityIdentifier("terminal-reload-error")
    }

    func errorDismissButton(action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: "xmark")
                .font(.system(size: 9.5, weight: .semibold))
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 28, height: 28)
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Dismiss"))
    }

    /// Scheme A: right-edge vertical collapsible floating dock.
    ///
    /// Keeps high-frequency actions in the thumb zone along the trailing edge
    /// without covering the bottom command prompt, and folds into a slim
    /// magnetic edge handle on tap or right-swipe.
    @ViewBuilder
    private func verticalFloatingDock(
        trailingPad: CGFloat,
        bottomPad: CGFloat,
        alignment: Alignment
    ) -> some View {
        VStack(alignment: .trailing, spacing: 6) {
            if isScrolledBack {
                jumpToBottomButton
                    .padding(.trailing, dockCollapsed ? 8 : 0)
            }

            if dockCollapsed {
                collapsedEdgeHandle
            } else {
                verticalDockCapsule
            }
        }
        .padding(.trailing, dockCollapsed ? max(0, trailingPad - 12) : max(8, trailingPad - 4))
        .padding(.bottom, max(12, bottomPad))
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: alignment)
    }

    var jumpToBottomButton: some View {
        Button {
            onScroll(.bottom)
        } label: {
            Image(systemName: "arrow.down.to.line")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(palette.ink)
                .frame(width: 38, height: 38)
                .background(.ultraThinMaterial, in: Circle())
                .background(palette.card.opacity(0.6), in: Circle())
                .overlay { Circle().strokeBorder(mode.insetStroke, lineWidth: 1) }
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Jump to bottom"))
        .accessibilityIdentifier("terminal-jump-bottom")
    }

    private var verticalDockCapsule: some View {
        let sections = TerminalWorkbenchChromeLayout.dockSections(
            allowsInput: allowsInput,
            hasSnapshotReader: onOpenSnapshotReader != nil
        )
        return VStack(spacing: 0) {
            ForEach(Array(sections.enumerated()), id: \.offset) { sectionIndex, section in
                if sectionIndex > 0 {
                    verticalDockDivider
                }
                ForEach(section) { item in
                    dockActionButton(item, action: { performDockAction(item.action) })
                }
            }
        }
        .padding(.vertical, 2)
        .frame(width: 44)
        .background(.ultraThinMaterial, in: Capsule(style: .continuous))
        .background(palette.card.opacity(0.62), in: Capsule(style: .continuous))
        .overlay {
            Capsule(style: .continuous).strokeBorder(mode.insetStroke, lineWidth: 1)
        }
        .gesture(
            DragGesture(minimumDistance: 16)
                .onEnded { value in
                    if value.translation.width > 24, abs(value.translation.height) < 60 {
                        UIImpactFeedbackGenerator(style: .light).impactOccurred()
                        dockCollapsed = true
                    }
                }
        )
        .transition(.move(edge: .trailing).combined(with: .opacity))
    }

    var collapsedEdgeHandle: some View {
        let shape = UnevenRoundedRectangle(
            topLeadingRadius: 12,
            bottomLeadingRadius: 12,
            bottomTrailingRadius: 0,
            topTrailingRadius: 0,
            style: .continuous
        )
        return Button {
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            dockCollapsed = false
        } label: {
            Image(systemName: "chevron.left")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 22, height: 54)
                .background(.ultraThinMaterial, in: shape)
                .background(palette.card.opacity(0.65), in: shape)
                .overlay {
                    shape.strokeBorder(mode.insetStroke, lineWidth: 1)
                }
                .frame(minWidth: SeSpace.hitTarget, minHeight: SeSpace.hitTarget, alignment: .trailing)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .gesture(
            DragGesture(minimumDistance: 12)
                .onEnded { value in
                    if value.translation.width < -16 {
                        UIImpactFeedbackGenerator(style: .light).impactOccurred()
                        dockCollapsed = false
                    }
                }
        )
        .accessibilityLabel(Text("Expand quick dock"))
        .accessibilityIdentifier("terminal-dock-expand")
        .transition(.move(edge: .trailing).combined(with: .opacity))
    }

    func dockActionButton(
        _ item: TerminalWorkbenchChromeLayout.DockItem,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: item.systemImage)
                .font(.system(size: item.subtle ? 12 : 15, weight: item.subtle ? .semibold : .medium))
                .foregroundStyle(
                    item.highlighted ? palette.accent : (item.subtle ? palette.inkSecondary : palette.ink)
                )
                .frame(width: 38, height: 38)
                .background(
                    item.highlighted ? palette.accentSubtle : Color.clear,
                    in: Circle()
                )
                .seHitTarget()
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: item.accessibilityLabel))
        .accessibilityIdentifier(item.identifier)
    }

    private func performDockAction(_ action: TerminalWorkbenchChromeLayout.DockAction) {
        switch action {
        case .keyboard:
            onFocusKeyboard()
        case .snapshotReader:
            onOpenSnapshotReader?()
        case .attach:
            model.present(.attach)
        case .more:
            model.present(.more)
        case .collapse:
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            dockCollapsed = true
        }
    }

    private var verticalDockDivider: some View {
        Rectangle()
            .fill(mode.insetStroke)
            .frame(width: 18, height: 1)
            .padding(.vertical, 2)
    }
}
