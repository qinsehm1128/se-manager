import Foundation
import Testing
@testable import SeRemote

@MainActor
@Suite("Cold launch and shell entry points")
struct ShellEntryTests {
    private func withHost(_ test: (UserDefaults, RemoteLink) throws -> Void) throws {
        let suite = UUID().uuidString
        let defaults = try #require(UserDefaults(suiteName: suite))
        var host = RemoteLink(accessURL: try #require(URL(string: "https://fixture.invalid")), bearer: "fixture")
        host.hostId = suite
        defer {
            defaults.removePersistentDomain(forName: suite)
            KeychainStore.deleteBearer(account: host.id.uuidString)
        }
        let store = ConnectionStore(defaults: defaults)
        store.connect(link: host)
        store.didConnect(host)
        try test(defaults, host)
    }

    @Test func resumesLastSuccessfulHostUnlessDisabled() throws {
        try withHost { defaults, host in
            let settings = AppSettings(defaults: defaults)
            let store = ConnectionStore(defaults: defaults)
            store.resumeAtLaunch(enabled: settings.autoReconnectLastHost)
            #expect(store.activeLink?.id == host.id)
            settings.autoReconnectLastHost = false
            let cold = ConnectionStore(defaults: defaults)
            cold.resumeAtLaunch(enabled: AppSettings(defaults: defaults).autoReconnectLastHost)
            #expect(cold.activeLink == nil)
        }
    }

    @Test func disconnectPreservesPairingAndSuppressesResumeUntilManualConnection() throws {
        try withHost { defaults, host in
            let store = ConnectionStore(defaults: defaults)
            store.resumeAtLaunch(enabled: true)
            store.disconnect()
            store.didConnect(host) // A delayed success cannot re-arm the launch policy.
            store.resumeAtLaunch(enabled: true)
            #expect(store.activeLink == nil)
            #expect(KeychainStore.loadBearer(account: host.id.uuidString) == "fixture")
            let cold = ConnectionStore(defaults: defaults)
            cold.resumeAtLaunch(enabled: true)
            #expect(cold.activeLink == nil)
            cold.connect(link: try #require(cold.savedLinks.first))
            cold.didConnect(host)
            let next = ConnectionStore(defaults: defaults)
            next.resumeAtLaunch(enabled: true)
            #expect(next.activeLink?.id == host.id)
        }
    }

    @Test func revokedOrMissingCredentialNeverDials() throws {
        try withHost { defaults, host in
            let store = ConnectionStore(defaults: defaults)
            store.savedLinks[0].isRevoked = true
            store.resumeAtLaunch(enabled: true)
            #expect(store.activeLink == nil && !store.pairingRequested)
            KeychainStore.deleteBearer(account: host.id.uuidString)
            let cold = ConnectionStore(defaults: defaults)
            cold.resumeAtLaunch(enabled: true)
            #expect(cold.activeLink == nil && !cold.pairingRequested)
        }
    }

    @Test func failedLaunchReturnsHomeOnlyOnceAndCanRetry() throws {
        try withHost { defaults, host in
            let store = ConnectionStore(defaults: defaults)
            store.resumeAtLaunch(enabled: true)
            #expect(store.activeLink?.id == host.id)
            store.initialConnectionFailed(host)
            store.resumeAtLaunch(enabled: true)
            #expect(store.activeLink == nil && store.errorMessage != nil)
            store.connect(link: host)
            #expect(store.activeLink?.id == host.id && store.errorMessage == nil)
            store.didConnect(host)
            store.initialConnectionFailed(host)
            #expect(store.activeLink?.id == host.id)
        }
    }

    @Test func remoteTabOnlyEntersReadyAuthorizedHost() {
        var nav = ShellNavigationState()
        let request = TerminalOpenRequest(attach: .workspace(terminalID: "live"), title: "zsh", cwd: "/repo")
        nav.open(request)
        for allowed in [true, false] {
            for supported in [true, false, nil] {
                nav.selectTab(.remoteControl, allowed: allowed, supported: supported, phase: .connected)
                #expect(nav.destination == .remoteControl)
                #expect(nav.remoteShowsSession == (allowed && supported == true))
                nav.remoteShowsSession = false
                nav.select(.terminals)
                #expect(nav.openRequest == request && nav.workbenchVisible)
            }
        }
        nav.selectTab(.remoteControl, allowed: true, supported: true, phase: .failed("offline"))
        #expect(!nav.remoteShowsSession)
    }

    @Test func settingsAndFilesRemainReachableAcrossLayouts() {
        for (width, regular, pad, vertical) in [(390.0, false, false, false), (669, true, false, false),
                                              (951, true, false, true), (510, false, true, false), (1194, true, true, false)] {
            let sidebar = ShellPresentation.usesSidebar(isRegular: regular, width: width)
            let actions = ShellHubAction.toolbar(usesSidebar: sidebar, isPad: pad, verticalTabs: vertical)
            #expect(actions.contains(.settings))
            #expect(actions.contains(.files))
            #expect(actions.contains(.drawer) == (pad || sidebar || vertical))
        }
    }
}
