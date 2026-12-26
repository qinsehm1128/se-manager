import SwiftUI
import UIKit

/// Fullscreen arrangement of the session: the canvas fills the screen and the
/// controls stay inside the safe area. All content comes from the session page,
/// so both show the same canvas and offer the same tools.
struct DesktopFullscreenPage<Stage: View, Bar: View, Tools: View, Pad: View, Keyboard: View>: View {
    @Binding var expanded: Bool
    let controlling: Bool
    let showsShortcuts: Bool
    let onInput: (DesktopInputMessage) -> Void
    let onLandscapeChange: (Bool) -> Void
    /// Receives the space its own overlays must keep clear.
    @ViewBuilder let stage: (EdgeInsets) -> Stage
    @ViewBuilder let bar: () -> Bar
    @ViewBuilder let tools: () -> Tools
    @ViewBuilder let trackpad: () -> Pad
    @ViewBuilder let keyboard: () -> Keyboard

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var ballCenter: CGPoint?
    @State private var dragStart: CGPoint?

    private let barHeight: CGFloat = 52

    var body: some View {
        GeometryReader { proxy in
            let safe = proxy.safeAreaInsets
            ZStack {
                stage(EdgeInsets(
                    top: safe.top + barHeight, leading: safe.leading + 8,
                    bottom: safe.bottom + (showsShortcuts ? DesktopShortcutBar.height : 8), trailing: safe.trailing + 8
                ))
                .ignoresSafeArea()
                VStack(spacing: 0) {
                    bar().padding(.horizontal, 8).frame(height: barHeight)
                    GeometryReader { area in floating(in: area.size) }
                    if showsShortcuts { DesktopShortcutBar(onInput: onInput) }
                    keyboard()
                }
            }
        }
        .foregroundStyle(palette.ink)
        .tint(palette.accent)
        .background(Color.black.ignoresSafeArea())
        .statusBarHidden(true)
        .persistentSystemOverlays(.hidden)
        .onChange(of: verticalSizeClass == .compact, initial: true) { _, landscape in onLandscapeChange(landscape) }
    }

    private func floating(in size: CGSize) -> some View {
        let proposed = ballCenter ?? CGPoint(x: 0, y: size.height / 2)
        let center = dragStart == nil ? DesktopFloatingBallLayout.snappedCenter(for: proposed, in: size) : proposed
        let trailing = DesktopFloatingBallLayout.isTrailing(center, in: size)
        return ZStack {
            // Opposite the ball, so neither covers the other. The open strip spans
            // the width, and the pad would take its touches; it is hidden rather
            // than removed, because removing it releases a locked drag.
            trackpad()
                .opacity(expanded ? 0 : 1)
                .allowsHitTesting(!expanded)
                .disabled(expanded)
                .accessibilityHidden(expanded)
                .padding(8)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: trailing ? .bottomLeading : .bottomTrailing)
            if expanded {
                strip(trailing: trailing)
                    .frame(width: max(0, size.width - DesktopFloatingBallLayout.expandedEdgeInset * 2),
                           alignment: trailing ? .trailing : .leading)
                    .position(x: size.width / 2, y: center.y)
                    .transition(.opacity)
            } else {
                ball
                    .highPriorityGesture(drag(from: center, in: size))
                    .position(center)
                    .transition(.opacity)
            }
        }
        .animation(reduceMotion ? nil : SeNocturneMotion.quick, value: expanded)
    }

    private var ball: some View {
        Button { expanded = true } label: {
            Image(systemName: "slider.horizontal.3")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(controlling ? palette.accent : palette.ink)
                .frame(width: DesktopFloatingBallLayout.diameter, height: DesktopFloatingBallLayout.diameter)
                .background(theme.sheetSurface.opacity(0.8), in: Circle())
                .overlay(Circle().strokeBorder(palette.stroke, lineWidth: 1))
                .contentShape(Circle())
        }
        .buttonStyle(SePressable(scale: 0.94))
        .accessibilityLabel(Text("Remote control menu"))
        .accessibilityValue(Text(controlling ? String(localized: "控制") : String(localized: "观看")))
        .accessibilityIdentifier("desktop.fullscreen.ball")
    }

    private func strip(trailing: Bool) -> some View {
        HStack(spacing: 0) {
            if !trailing { collapse(image: "chevron.left") }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 0) { tools() }
                ScrollView(.horizontal, showsIndicators: false) { HStack(spacing: 0) { tools() } }
            }
            if trailing { collapse(image: "chevron.right") }
        }
        .padding(.horizontal, 4)
        .frame(height: 48)
        .background(theme.sheetSurface.opacity(0.96), in: Capsule())
        .overlay(Capsule().strokeBorder(palette.stroke, lineWidth: 1))
        .clipShape(Capsule())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("desktop.fullscreen.strip")
    }

    private func collapse(image: String) -> some View {
        Button { expanded = false } label: {
            Image(systemName: image)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Collapse"))
        .accessibilityIdentifier("desktop.fullscreen.collapse")
    }

    /// Follows the finger and snaps to the nearest edge on release.
    private func drag(from center: CGPoint, in size: CGSize) -> some Gesture {
        DragGesture(minimumDistance: 6, coordinateSpace: .global)
            .onChanged { value in
                let start = dragStart ?? center
                dragStart = start
                ballCenter = CGPoint(x: start.x + value.translation.width, y: start.y + value.translation.height)
            }
            .onEnded { _ in
                withAnimation(reduceMotion ? nil : .spring(duration: 0.3)) {
                    dragStart = nil
                    ballCenter = ballCenter.map { DesktopFloatingBallLayout.snappedCenter(for: $0, in: size) }
                }
            }
    }
}

/// One scrolling row of host shortcuts along the bottom of fullscreen.
struct DesktopShortcutBar: View {
    static let height: CGFloat = 48
    let onInput: (DesktopInputMessage) -> Void

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @State private var state = DesktopVirtualKeyboardState()

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(DesktopVirtualKeyboardCatalog.shortcutBarKeys) { shortcut in
                    Button { fire(shortcut) } label: {
                        Text(shortcut.label)
                            .font(SeNocturneType.font(11.5, weight: .medium, mono: true))
                            .foregroundStyle(palette.ink)
                            .padding(.horizontal, 10)
                            .frame(minWidth: 44)
                            .frame(height: 32)
                            .background(theme.sheetSurface.opacity(0.85), in: Capsule())
                            .overlay(Capsule().strokeBorder(palette.stroke, lineWidth: 0.75))
                            .frame(height: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(SePressable(scale: 0.94))
                    .accessibilityLabel(Text(shortcut.accessibilityLabel))
                }
            }
            .padding(.horizontal, 8)
        }
        .frame(height: Self.height)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("desktop.shortcutBar")
        .onDisappear { state.resetAll() }
    }

    private func fire(_ key: DesktopVirtualKey) {
        let messages = DesktopVirtualKeyboardCatalog.synthesizeInput(
            for: key, state: &state, timestamp: ProcessInfo.processInfo.systemUptime)
        guard !messages.isEmpty else { return }
        UIImpactFeedbackGenerator(style: .light).impactOccurred(intensity: 0.6)
        for message in messages { onInput(message) }
    }
}
