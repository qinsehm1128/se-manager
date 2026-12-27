import SwiftUI
import UIKit

/// Preferences affect this phone. Host identity comes from the connection store;
/// a selected host is not advertised as online before its handshake succeeds.
@MainActor
struct SettingsScreen: View {
    @Bindable var settings: AppSettings
    var store: ConnectionStore? = nil
    var onBack: () -> Void = {}
    var usesSystemChrome = false

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var mode
    @Environment(\.remoteDeviceLink) private var deviceLink
    @Environment(\.openURL) private var openURL
    @Environment(\.remoteControlSession) private var remoteControlSession
    private var permissionLink: RemoteLink? { deviceLink ?? store?.activeLink ?? store?.savedLinks.first }
    @State private var terminalTextScale = TerminalTextScale.current
    @State private var notificationDenied = false
    @State private var hostToForget: RemoteLink?
    /// Pushed in place; the Settings `init` signature is unchanged (RV-002).
    @State private var showsRemoteControl = false
    @State private var remotePreferences = RemoteControlPreferences()

    var body: some View {
        ScrollView(.vertical, showsIndicators: false) {
            VStack(alignment: .leading, spacing: 0) {
                if !usesSystemChrome {
                    SeNavBar(
                        title: String(localized: "Settings"),
                        subtitle: hostSubtitle,
                        onBack: onBack
                    )
                } else if !hostSubtitle.isEmpty {
                    Text(hostSubtitle)
                        .font(SeNocturneType.font(10.5, mono: true))
                        .foregroundStyle(palette.inkTertiary)
                        .padding(.horizontal, 18)
                        .padding(.top, 6)
                        .padding(.bottom, 4)
                }

                SeGroupLabel(title: String(localized: "Hosts"), count: nil)
                SeGroupCard {
                    if let host = store?.activeLink ?? store?.savedLinks.first {
                        SeRowItem(icon: .hosts, title: host.title, detail: host.originHost, value: nil) {
                            EmptyView()
                        }
                    } else {
                        SeRowItem(icon: .hosts, title: String(localized: "No hosts yet")) {
                            EmptyView()
                        }
                    }
                    if let store, store.activeLink != nil {
                        SeRowItem(title: String(localized: "Disconnect host"), action: {
                            onBack()
                            store.disconnect()
                        }) { EmptyView() }
                        .accessibilityIdentifier("settings.disconnect")
                    }
                    SeRowItem(title: String(localized: "Auto-connect to last host")) {
                        SeToggle(isOn: $settings.autoReconnectLastHost, label: String(localized: "Auto-connect to last host"))
                    }
                    SeRowItem(icon: .desktop, title: String(localized: "Remote Control"), action: { showsRemoteControl = true }) {
                        Image(systemName: "chevron.right").foregroundStyle(palette.inkSecondary).accessibilityHidden(true)
                    }
                    .accessibilityIdentifier("settings.remote-control")
                }
                .padding(.horizontal, 18)

                if let link = permissionLink {
                    SeGroupLabel(
                        title: String(localized: "Device access"),
                        count: nil,
                        info: String(localized: "Permissions are managed on the host.")
                    )
                    SeGroupCard {
                        SeRowItem(icon: .lock, title: String(localized: "Device name"),
                                  detail: link.deviceName ?? String(localized: "This device")) {
                            EmptyView()
                        }
                        if let scopes = link.scopes {
                            if scopes.isEmpty {
                                SeRowItem(title: String(localized: "No permissions granted")) { EmptyView() }
                            } else {
                                ForEach(Array(Set(scopes)).sorted(), id: \.self) { scope in
                                    SeRowItem(title: DeviceScope.label(for: scope)) { EmptyView() }
                                }
                            }
                        } else {
                            SeRowItem(title: String(localized: "Legacy pairing"),
                                      detail: String(localized: "No scope restrictions")) { EmptyView() }
                        }
                    }
                    .padding(.horizontal, 18)
                }

                SeGroupLabel(title: String(localized: "Appearance"), count: nil)
                SeGroupCard {
                    SeRowItem(title: String(localized: "Theme")) {
                        SeThemePick(appearance: $settings.appearance)
                    }
                    SeRowItem(title: String(localized: "Language")) {
                        Menu {
                            ForEach(AppLanguage.allCases) { language in
                                Button(languageTitle(language)) { settings.language = language }
                            }
                        } label: {
                            Text(languageTitle(settings.language))
                                .font(SeNocturneType.font(9, mono: true))
                                .foregroundStyle(palette.inkTertiary)
                                .frame(minWidth: 44, minHeight: 44, alignment: .trailing)
                        }
                        .accessibilityIdentifier("settings.language")
                    }
                    SeRowItem(title: String(localized: "Terminal font size")) {
                        HStack(spacing: 4) {
                            scaleButton("A−", direction: -1)
                            scaleButton("A+", direction: 1)
                        }
                    }
                    SeRowItem(title: String(localized: "Network & FPS")) {
                        SeToggle(isOn: $settings.showNetworkTelemetry, label: String(localized: "Network & FPS"))
                    }
                }
                .padding(.horizontal, 18)

                SeGroupLabel(title: String(localized: "Interaction"), count: nil)
                SeGroupCard {
                    SeRowItem(title: String(localized: "Haptics")) {
                        SeToggle(isOn: $settings.hapticsEnabled, label: String(localized: "Haptics"))
                    }
                    SeRowItem(title: String(localized: "Notifications")) {
                        SeToggle(isOn: $settings.notificationsEnabled, label: String(localized: "Notifications"))
                    }
                }
                .padding(.horizontal, 18)

                if notificationDenied {
                    HStack(spacing: 8) {
                        Text("Notifications are not allowed. Enable them in iOS Settings to receive background alerts.")
                            .font(SeNocturneType.font(11))
                            .foregroundStyle(palette.warning)
                        Spacer(minLength: 0)
                        if let url = URL(string: UIApplication.openSettingsURLString) {
                            Button { openURL(url) } label: {
                                Text("Open Settings", tableName: "Connection")
                                    .font(SeNocturneType.font(12, weight: .semibold))
                                    .foregroundStyle(palette.accent)
                                    .fixedSize()
                                    .seHitTarget()
                            }
                            .buttonStyle(SePressable())
                            .accessibilityIdentifier("settings.notifications.open")
                        }
                    }
                    .padding(.horizontal, 18)
                    .padding(.top, 4)
                }

                if let host = store?.activeLink ?? store?.savedLinks.first {
                    SeGroupLabel(title: String(localized: "Privacy"), count: nil)
                    SeGroupCard {
                        SeRowItem(title: String(localized: "Unpair this host"), destructive: true, action: {
                            hostToForget = host
                        }) {
                            EmptyView()
                        }
                    }
                    .padding(.horizontal, 18)
                }

                Text(versionLine)
                    .font(SeNocturneType.font(9, mono: true))
                    .foregroundStyle(palette.inkTertiary)
                    .padding(.horizontal, 18)
                    .padding(.top, 16)
                    .padding(.bottom, 28)
            }
        }
        .background(SeVelvetBackdrop())
        .foregroundStyle(palette.ink)
        .tint(palette.accent)
        .navigationTitle(usesSystemChrome ? String(localized: "Settings") : "")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { terminalTextScale = TerminalTextScale.current }
        .task {
            if settings.notificationsEnabled { notificationDenied = await SeNotifications.isDenied() }
        }
        .onChange(of: terminalTextScale) { _, scale in TerminalTextScale.current = scale }
        .onChange(of: settings.notificationsEnabled) { _, enabled in
            guard enabled else { return }
            notificationDenied = false
            Task { @MainActor in
                let granted = await SeNotifications.requestAuthorization()
                if !granted {
                    settings.notificationsEnabled = false
                    notificationDenied = true
                }
            }
        }
        .seHaptic(.selection, trigger: settings.language)
        .seHaptic(.selection, trigger: settings.appearance)
        .sheet(isPresented: $showsRemoteControl) {
            NavigationStack {
                RemoteControlSettingsScreen(
                    preferences: remotePreferences,
                    session: remoteControlSession,
                    onBack: { showsRemoteControl = false }
                )
            }
            .presentationDetents([.large])
            .presentationDragIndicator(.visible)
        }
        .alert("Unpair host?", isPresented: Binding(
            get: { hostToForget != nil },
            set: { if !$0 { hostToForget = nil } }
        )) {
            Button("Cancel", role: .cancel) { hostToForget = nil }
            Button("Unpair", role: .destructive) {
                if let host = hostToForget {
                    ShellPairingActivity().forget(host)
                    store?.forget(host)
                }
                hostToForget = nil
            }
        } message: {
            Text("This deletes the host and saved access key from this device. Re-pair to connect again.")
        }
    }

    private var hostSubtitle: String {
        guard let host = store?.activeLink ?? store?.savedLinks.first else {
            return String(localized: "This device · Unpaired")
        }
        return String(localized: "\(host.title) · Saved")
    }

    private var versionLine: String {
        guard let builtAt = Self.binaryBuildTimestamp() else { return ShellPresentation.appVersion }
        return "\(ShellPresentation.appVersion) · \(String(localized: "Built \(builtAt)"))"
    }

    private static func binaryBuildTimestamp() -> String? {
        let candidates: [URL] = [
            Bundle.main.bundleURL.appendingPathComponent("SeRemote.debug.dylib"),
            Bundle.main.executableURL,
        ].compactMap { $0 }
        for url in candidates {
            if let values = try? url.resourceValues(forKeys: [.contentModificationDateKey]),
               let date = values.contentModificationDate {
                return date.formatted(.dateTime.month(.twoDigits).day(.twoDigits).hour().minute())
            }
        }
        return nil
    }

    private func languageTitle(_ language: AppLanguage) -> String {
        switch language {
        case .system: String(localized: "Follow system")
        case .english: "English"
        case .simplifiedChinese: String(localized: "Simplified Chinese")
        }
    }

    private func scaleButton(_ title: String, direction: Int) -> some View {
        Button {
            terminalTextScale = TerminalTextScale.nudge(terminalTextScale, by: direction)
        } label: {
            Text(title)
                .font(SeNocturneType.font(9, mono: true))
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 30, height: 30)
                .background(mode.insetFill, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay {
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(mode.insetStroke, lineWidth: 1)
                }
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(SePressable())
        .accessibilityLabel(direction > 0 ? String(localized: "Increase terminal font size") : String(localized: "Decrease terminal font size"))
    }
}
