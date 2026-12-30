import SwiftUI

/// Display and quality in one menu that closes on selection. It takes only the
/// socket, so live telemetry around it never rebuilds the open menu.
struct DesktopDisplayMenu: View {
    let socket: DesktopSocket
    @AppStorage(DesktopQualityPreset.storageKey) private var qualityRaw = DesktopQualityPreset.balanced.rawValue
    @Environment(\.sePalette) private var palette

    var body: some View {
        Menu {
            if socket.displays.count >= 2 {
                Picker(String(localized: "显示器"), selection: display) {
                    ForEach(socket.displays, id: \.id) { Text(verbatim: $0.name).tag($0.id) }
                }
                .pickerStyle(.inline)
            }
            let show120 = socket.supportsClarityV1 && UIScreen.main.maximumFramesPerSecond >= 120
            let selected = DesktopLiveQualityPreset.stored(qualityRaw)
            Picker(String(localized: "画质"), selection: Binding(
                get: { selected == .original120 && !show120 ? DesktopLiveQualityPreset.original.rawValue : selected.rawValue },
                set: { qualityRaw = $0 }
            )) {
                if socket.supportsClarityV1 {
                    ForEach(DesktopLiveQualityPreset.allCases.filter { $0 != .original120 || show120 }) { preset in
                        Label(preset.title, systemImage: preset.systemImage).tag(preset.rawValue)
                    }
                } else {
                    ForEach(DesktopQualityPreset.allCases) { preset in
                        Label(preset.title, systemImage: preset.systemImage).tag(preset.rawValue)
                    }
                }
            }
            .pickerStyle(.inline)
        } label: {
            Image(systemName: socket.displays.count >= 2 ? "display.2" : "display")
                .font(.system(size: 15, weight: .medium))
                .foregroundStyle(palette.ink)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .accessibilityLabel(Text(String(localized: "显示")))
        .accessibilityIdentifier("desktop.displayMenu")
    }

    private var display: Binding<String> {
        Binding(
            get: { socket.selectedDisplay ?? "" },
            set: { if $0 != socket.selectedDisplay { socket.selectDisplay($0) } }
        )
    }
}

/// System actions and common shortcuts, shared by the deck, More and fullscreen.
struct DesktopSystemMenuItems: View {
    let socket: DesktopSocket
    let onInput: (DesktopInputMessage) -> Void
    let onSleep: () -> Void

    var body: some View {
        item(.spotlight, String(localized: "Spotlight"), "magnifyingglass")
        item(.allWindows, String(localized: "所有窗口"), "square.grid.2x2")
        item(.spaceLeft, String(localized: "左侧桌面空间"), "arrow.left.square")
        item(.spaceRight, String(localized: "右侧桌面空间"), "arrow.right.square")
        Divider()
        ForEach(DesktopVirtualKeyboardCatalog.quickShortcuts.prefix(7)) { shortcut in
            Button(shortcut.label) {
                var state = DesktopVirtualKeyboardState()
                for message in DesktopVirtualKeyboardCatalog.synthesizeInput(for: shortcut, state: &state) {
                    onInput(message)
                }
            }
        }
        if allows(.sleep) {
            Divider()
            Button(role: .destructive, action: onSleep) {
                Label(String(localized: "睡眠"), systemImage: "moon.zzz")
            }
        }
    }

    private func allows(_ key: DesktopCapabilities.SystemKey) -> Bool {
        socket.capabilities?.allowsSystemKey(key) ?? false
    }

    @ViewBuilder
    private func item(_ key: DesktopCapabilities.SystemKey, _ title: String, _ image: String) -> some View {
        if allows(key) {
            Button { _ = socket.sendSystemKey(key) } label: { Label(title, systemImage: image) }
        }
    }
}
