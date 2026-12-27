import SwiftUI
import UIKit

struct DesktopTrackpadView: View {
    let displayID: String?
    let enabled: Bool
    @Binding var locked: Bool
    @Binding var fingerMode: DesktopTrackpadFingerMode
    let pointer: DesktopPointerController
    let height: CGFloat
    let onInput: (DesktopInputMessage) -> Void
    let onSystemKey: (DesktopCapabilities.SystemKey) -> Void

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                surface(rail: false)
                    .overlay(alignment: .bottomLeading) { if enabled { fingerModes } }
                surface(rail: true)
                    .frame(width: 44)
                    .overlay {
                        Capsule().fill(palette.inkTertiary.opacity(0.6))
                            .frame(width: 4).padding(.vertical, 12).allowsHitTesting(false)
                    }
            }
            .overlay {
                if !enabled { Image(systemName: "lock").foregroundStyle(palette.inkTertiary).allowsHitTesting(false) }
            }
            Divider().overlay(theme.hairline)
            HStack(spacing: 0) {
                Button { click(.left) } label: {
                    Image(systemName: locked ? "lock.fill" : "computermouse")
                        .foregroundStyle(locked ? palette.accent : palette.ink)
                        .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .highPriorityGesture(LongPressGesture(minimumDuration: 0.45).onEnded { _ in toggleLock() })
                .accessibilityLabel(Text(locked ? String(localized: "轻点放下") : String(localized: "Left click")))
                .accessibilityAction(named: Text("Toggle drag lock")) { toggleLock() }
                .accessibilityIdentifier("desktop.trackpad.left")
                Divider().overlay(theme.hairline)
                Button { click(.right) } label: {
                    Image(systemName: "computermouse.fill")
                        .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text("Right click"))
                .accessibilityIdentifier("desktop.trackpad.right")
            }
            .frame(height: 44)
        }
        .foregroundStyle(palette.ink)
        .frame(height: height)
        .background(theme.insetFill, in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(locked ? palette.accent : palette.stroke))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Trackpad"))
        .accessibilityIdentifier("desktop.trackpad")
        .disabled(!enabled)
        .allowsHitTesting(enabled)
    }

    private var fingerModes: some View {
        HStack(spacing: 0) {
            ForEach(DesktopTrackpadFingerMode.allCases) { mode in
                let selected = fingerMode == mode
                Button { select(mode) } label: {
                    Text(mode.title)
                        .font(SeNocturneType.font(11, weight: selected ? .semibold : .medium))
                        .lineLimit(1)
                        .fixedSize()
                        .foregroundStyle(selected ? palette.accent : palette.inkSecondary)
                        .frame(minWidth: 44, minHeight: 28)
                        .background(selected ? palette.accentSubtle : Color.clear, in: Capsule())
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text(mode.accessibilityLabel))
                .accessibilityAddTraits(selected ? .isSelected : [])
                .accessibilityIdentifier("desktop.trackpad.mode.\(mode.rawValue)")
            }
        }
        .background { Capsule().fill(theme.sheetSurface.opacity(0.9)).frame(height: 32) }
        .padding(.leading, 6)
    }

    private func select(_ mode: DesktopTrackpadFingerMode) {
        guard mode != fingerMode else { return }
        // A held button would turn the new gesture into a drag.
        if locked, mode != .single { toggleLock() }
        fingerMode = mode
        UISelectionFeedbackGenerator().selectionChanged()
    }

    private func surface(rail: Bool) -> some View {
        DesktopTrackpadSurface(displayID: displayID, enabled: enabled, locked: locked, rail: rail,
                               fingerMode: rail ? .single : fingerMode,
                               pointer: pointer, onInput: onInput, onDrop: toggleLock, onSystemKey: onSystemKey)
    }

    private func click(_ button: DesktopMouseButton) {
        guard enabled, let displayID else { return }
        if locked, button == .left { toggleLock(); return }
        let point = pointer.pointer(for: displayID)
        onInput(.pointer(display: displayID, u: point.x, v: point.y))
        onInput(.click(display: displayID, button: button.wire, count: 1))
    }

    private func toggleLock() {
        guard enabled, let displayID else { return }
        let point = pointer.pointer(for: displayID)
        onInput(.pointer(display: displayID, u: point.x, v: point.y))
        locked.toggle()
        if locked { fingerMode = .single }
        onInput(.button(button: "left", down: locked))
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
    }
}

private struct DesktopTrackpadSurface: UIViewRepresentable {
    let displayID: String?
    let enabled: Bool
    let locked: Bool
    let rail: Bool
    let fingerMode: DesktopTrackpadFingerMode
    let pointer: DesktopPointerController
    let onInput: (DesktopInputMessage) -> Void
    let onDrop: () -> Void
    let onSystemKey: (DesktopCapabilities.SystemKey) -> Void

    func makeUIView(context: Context) -> DesktopTouchSurface {
        let view = DesktopTouchSurface(frame: .zero)
        view.isScrollRail = rail
        view.isAccessibilityElement = true
        view.accessibilityTraits = [.allowsDirectInteraction]
        view.accessibilityLabel = rail ? String(localized: "Scroll", table: "DesktopControl") : String(localized: "Trackpad surface")
        return view
    }

    func updateUIView(_ view: DesktopTouchSurface, context: Context) {
        if displayID != view.displayID || !enabled || fingerMode != view.fingerMode { view.detach() }
        // SwiftUI's accessibilityHidden does not reach this UIKit element.
        view.isAccessibilityElement = context.environment.isEnabled
        view.displayID = displayID
        view.acceptsInput = enabled
        view.pointerController = pointer
        view.dragLocked = locked
        view.fingerMode = fingerMode
        view.onDrop = onDrop
        view.onSystemKey = onSystemKey
        view.onInput = onInput
    }

    static func dismantleUIView(_ view: DesktopTouchSurface, coordinator: ()) { view.detach() }
}

struct DesktopModifierStatus: View {
    @Binding var state: DesktopVirtualKeyboardState
    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme

    var body: some View {
        if state.hasAnyActive {
            HStack(spacing: 0) {
                ForEach(DesktopModifierKind.allCases, id: \.self) { kind in
                    let value = state.state(for: kind)
                    if value.isActive {
                        Button { state.set(kind, to: .off) } label: {
                            HStack(spacing: 2) {
                                Image(systemName: kind.symbol)
                                Image(systemName: value == .locked ? "lock.fill" : "xmark").font(.caption2)
                            }
                            .foregroundStyle(palette.accent)
                            .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(Text(kind.name))
                        .accessibilityIdentifier("desktop.modifier.\(kind.rawValue)")
                    }
                }
            }
            .background(theme.sheetSurface.opacity(0.95), in: Capsule())
        }
    }
}

private extension DesktopModifierKind {
    var symbol: String {
        switch self {
        case .shift: "shift"
        case .alt: "option"
        case .meta: "command"
        case .control: "control"
        }
    }
    var name: String {
        switch self {
        case .shift: "Shift"
        case .alt: "Option"
        case .meta: "Command"
        case .control: "Control"
        }
    }
}
