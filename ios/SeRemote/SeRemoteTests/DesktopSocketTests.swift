import Foundation
import Testing
import UIKit
@testable import SeRemote

@MainActor
struct DesktopSocketTests {
    @Test func desktopPathTransitions() {
        for (wasOnline, previous, current, changed) in [
            (true, "wifi", "cellular", true), (true, "cellular", "wifi", true),
            (false, "wifi", "wifi", true), (true, "wifi", "wifi", false)
        ] {
            #expect(WorkspaceSession.isMeaningfulPathChange(wasSatisfied: wasOnline,
                previousSignature: previous, signature: current) == changed)
        }
    }

    @Test func desktopRecoveryDecisionTable() {
        typealias Policy = DesktopRecovery
        let cases: [(Policy.Event, Policy.Phase, Bool, Policy.Action)] = [
            (.path, .streaming, true, .probe), (.foreground, .streaming, true, .probe),
            (.foreground, .streaming, false, .restart), (.path, .streaming, false, .restart),
            (.replaced, .streaming, true, .restart), (.replaced, .quic, true, .restart),
            (.path, .metadata, true, .restart), (.path, .webSocket, true, .restart),
            (.path, .auth, true, .restart), (.path, .backoff, true, .restart),
            (.offline, .metadata, true, .park), (.offline, .streaming, true, .keep),
            (.path, .offline, true, .restart), (.path, .stopped, false, .keep),
            (.foreground, .stopped, false, .keep)
        ]
        for (event, phase, valid, expected) in cases {
            #expect(Policy.action(event, phase: phase, valid: valid) == expected)
        }
        for (result, inbound, rebuild) in [(TransportLiveness.alive, false, false),
            (.dead, false, true), (.unknown, true, false), (.unknown, false, true)] {
            #expect(Policy.probeFailed(result, inbound: inbound) == rebuild)
        }
    }

    @Test func desktopAttemptHasOneDeadlineAndCappedJitter() {
        #expect(HostTunnelSession.handshakeSeconds == 60)
        for (elapsed, remaining) in [(0, 10), (6, 6), (11, 1), (12, 0), (19, 0)] {
            #expect(DesktopRecovery.handshakeSeconds(elapsed: Double(elapsed)) == Double(remaining))
        }
        for (retry, ceiling) in [(1, 1), (2, 2), (3, 4), (45, 4)] {
            let low = DesktopRecovery.backoff(retry, jitter: 0)
            let high = DesktopRecovery.backoff(retry, jitter: 1)
            #expect(low > .zero && low < high)
            #expect(high == .seconds(ceiling))
        }
    }

    @Test func newEndpointSupersedesOldOriginAttempt() async {
        let origin = URL(string: "https://old.invalid")!
        let client = HostHTTP(origin: origin, credentials: HostCredentials(accessURL: origin, bearer: "fixture"))
        let socket = DesktopSocket()
        socket.configure(http: client)
        await socket.open()
        let old = socket.transportGeneration
        client.bindOrigin(URL(string: "https://new.invalid")!)
        socket.endpointChanged()
        #expect(socket.transportGeneration > old)
        #expect(socket.state == .reconnecting)
        socket.close()
    }

    @Test func desktopHandshakeGateHonorsRemainingBudget() async {
        let gate = HostWebSocketOpenGate()
        do {
            try await gate.waitForOpen(seconds: DesktopRecovery.handshakeSeconds(elapsed: 11.999))
            Issue.record("A silent handshake cannot open")
        } catch {
            guard case HostError.network = error else { Issue.record("unexpected gate result"); return }
        }
    }

    @Test func desktopCredentialFailuresStopBothCarriers() {
        for code in ["UNAUTHORIZED", "AUTH_FAILED", "DEVICE_REVOKED", "FORBIDDEN"] {
            let error = DesktopRecovery.failure(code: code, capability: nil)
            #expect(!LinkOpenRetry.shouldRetry(error))
            if code == "DEVICE_REVOKED" {
                guard case .deviceRevoked = error else { Issue.record("lost revocation"); return }
            }
        }
        #expect(LinkOpenRetry.shouldRetry(DesktopRecovery.failure(code: "CLOSED", capability: nil)))
    }

    /// The host answers these and keeps the session open, so losing the stream
    /// afterwards is a network loss and must reconnect by itself.
    @Test(arguments: ["INPUT_FAILED", "CAPTURE_FAILED"])
    func dropAfterToleratedHostErrorStillReconnects(code: String) async throws {
        let socket = DesktopSocket()
        await socket.open()
        socket.setPreviewState(.streaming)
        try await socket.receivePreviewControl(["type": "error", "code": code])
        socket.endPreviewConnection(HostError.network("lost"), onQuic: true)
        #expect(socket.state == .reconnecting)
        socket.close()
    }

    @Test(arguments: ["DESKTOP_STOPPED", "DESKTOP_DISABLED", "CONTROL_DISABLED"])
    func dropAfterHostEndedTheSessionStaysStopped(code: String) async throws {
        let socket = DesktopSocket()
        await socket.open()
        socket.setPreviewState(.streaming)
        try await socket.receivePreviewControl(["type": "error", "code": code])
        socket.endPreviewConnection(HostError.network("closed"), onQuic: true)
        #expect(socket.state == .idle)
        #expect(socket.issue == DesktopIssue(code: code))
        socket.close()
    }

    @Test func attemptDeadlineOnlyCoversAHostThatNeverAnswered() async throws {
        let silent = DesktopSocket()
        await silent.open()
        silent.expirePreviewAttempt()
        #expect(silent.state == .reconnecting)
        silent.close()

        let answered = DesktopSocket()
        await answered.open()
        try await answered.receivePreviewControl(["type": "error", "code": "CAPTURE_FAILED"])
        answered.expirePreviewAttempt()
        #expect(answered.state == .idle)
        #expect(answered.issue == .captureFailed)
        answered.close()
    }

    @Test func busyHostAndGatewayErrorsAreRetried() {
        #expect(LinkOpenRetry.shouldRetry(DesktopRecovery.failure(code: "TOO_MANY_CONNECTIONS", capability: nil)))
        for status in [502, 503, 504] {
            let gateway = HostHTTP.desktopResponseError(statusCode: status, data: Data("<html></html>".utf8))
            #expect(LinkOpenRetry.shouldRetry(gateway))
        }
        let refused = HostHTTP.desktopResponseError(statusCode: 500, data: Data(#"{"code":"CAPTURE_FAILED"}"#.utf8))
        #expect(!LinkOpenRetry.shouldRetry(refused))
    }

    @Test func pathChangeSupersedesAttemptAndPreservesLastPicture() async throws {
        let socket = DesktopSocket()
        let image = try #require(UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2)).image { _ in }.cgImage)
        socket.setPreviewFrame(.image(image))
        await socket.open()
        let initial = socket.transportGeneration
        socket.networkChanged(available: false)
        #expect(socket.state == .reconnecting)
        #expect(socket.transportGeneration > initial)
        let parked = socket.transportGeneration
        socket.networkChanged(available: true)
        #expect(socket.transportGeneration > parked)
        #expect(socket.image === image)
        for (sameDisplay, keep) in [(false, false), (true, true)] {
            #expect(DesktopRecovery.keepPicture(newStream: true, sameDisplay: sameDisplay) == keep)
        }
        socket.close()
        let closed = socket.transportGeneration
        socket.networkChanged(available: true)
        #expect(socket.transportGeneration == closed)
        #expect(socket.frame == nil)
    }

    @Test func reconnectInputLogsOnceAndNeverReplays() {
        let socket = DesktopSocket()
        var operations: [String] = []
        var sent: [String] = []
        socket.onPreviewNetworkEvent = { operations.append($0) }
        socket.onPreviewInput = { sent.append($0["type"] as? String ?? "") }
        socket.setPreviewState(.reconnecting)
        socket.send(.text("fixture"))
        socket.send(.button(button: "left", down: true))
        socket.setPreviewState(.streaming)
        socket.renewInputLease()
        socket.suspendControl()
        #expect(operations == ["desktop_input_dropped"])
        #expect(sent.isEmpty)
    }

    @Test(arguments: [false, true])
    func interruptedAttemptReleasesOnlyTheOldCarrier(v2: Bool) async {
        let socket = DesktopSocket()
        await socket.open()
        socket.setPreviewInfo(DesktopInfo(supported: true, viewEnabled: true, controlEnabled: true,
            permissions: .init(screenRecording: true, accessibility: true), displays: [], codecs: ["jpeg"],
            streamFeatures: nil, desktopCapsVersion: 1, hostState: nil, wakeTarget: nil))
        socket.setPreviewCapabilities(v2 ? .offered : nil)
        socket.setPreviewState(.streaming)
        socket.applyUserControlRequest(true, canEnableControl: true)
        var frames = [[String: Any]]()
        socket.onPreviewInput = { frames.append($0) }
        socket.keyboard.toggleLock(.alt)
        socket.send(.button(button: "left", down: true))
        socket.send(.key(code: "a", down: true, modifiers: .init()))
        frames.removeAll()
        let old = socket.transportGeneration
        socket.networkChanged(available: true)
        #expect(socket.transportGeneration > old)
        #expect(socket.state == .reconnecting)
        #expect(!socket.controlActive && socket.desiredControlActive)
        #expect(!socket.keyboard.hasAnyActive)
        #expect(frames.compactMap { $0["type"] as? String } == ["button", "key", v2 ? "modifiers" : "key"])
        #expect(frames.compactMap { $0["down"] as? Bool }.allSatisfy { !$0 })
        socket.send(.text("fixture"))
        socket.close()
        #expect(frames.count == 3)
    }

    @Test func foregroundReplacesInterruptedHandshakeOnlyWhenPresented() async {
        let socket = DesktopSocket()
        await socket.open()
        let first = socket.transportGeneration
        socket.handleLifecycle(isBackground: true)
        socket.handleLifecycle(isBackground: false)
        #expect(socket.transportGeneration == first)
        await socket.open()
        #expect(socket.transportGeneration > first)
        socket.close()
    }

    @Test(arguments: ["watch", "disable", "close", "revoke"])
    func interruptedControlNeverReplaysOrRearmsAfterUserExit(_ exit: String) {
        let socket = DesktopSocket()
        socket.setPreviewVisible(true)
        socket.setPreviewInfo(DesktopInfo(supported: true, viewEnabled: true, controlEnabled: true,
            permissions: .init(screenRecording: true, accessibility: true), displays: [], codecs: ["jpeg"],
            streamFeatures: nil, desktopCapsVersion: 1, hostState: nil, wakeTarget: nil))
        socket.setPreviewState(.streaming)
        socket.applyUserControlRequest(true, canEnableControl: true)
        socket.suspendControl()
        socket.setPreviewState(.reconnecting)
        socket.keyboard.toggleLock(.alt)
        #expect(!socket.keyboard.hasAnyActive)
        #expect(socket.desiredControlActive)
        switch exit {
        case "watch": socket.applyUserControlRequest(false, canEnableControl: false)
        case "disable": socket.setControlActive(false)
        case "close": socket.close()
        default: socket.revoke()
        }
        #expect(!socket.desiredControlActive)
        #expect(socket.reconcileControlPersistence(.init(canEnableControl: true, controlActive: false),
                                                   reason: "restored") == .none)
    }

    @Test func rapidDisplaySwitchFencesOldFramesUntilFinalMeta() {
        var fence = DesktopDisplayFence()
        fence.request("A")
        #expect(!fence.accepts("A"))
        let initial = fence.acknowledge("A")
        #expect(initial)
        #expect(fence.accepts("A"))
        fence.request("B")
        fence.request("A")
        #expect(!fence.accepts("A"))
        let intermediate = fence.acknowledge("B")
        #expect(!intermediate)
        #expect(!fence.accepts("A"))
        let final = fence.acknowledge("A")
        #expect(final)
        #expect(fence.accepts("A"))
        #expect(!fence.accepts("B"))
    }

    @Test func displayFenceIgnoresUnrequestedMetaAndResetsOnDisconnect() {
        var fence = DesktopDisplayFence()
        fence.request("B")
        let unsolicited = fence.acknowledge("A")
        #expect(!unsolicited)
        #expect(fence.pending == ["B"])
        let matching = fence.acknowledge("B")
        #expect(matching)
        fence.reset()
        #expect(!fence.accepts("B"))
        let stale = fence.acknowledge("B")
        #expect(!stale)
    }

    @Test func switchingTabsDoesNotCloseTheOneWorkspaceDesktop() async {
        let socket = DesktopSocket()
        let origin = URL(string: "http://localhost:53240")!
        socket.configure(http: HostHTTP(origin: origin, credentials: HostCredentials(accessURL: origin, bearer: "fixture")))
        socket.setVisible(true)
        await socket.open()
        #expect(socket.isOpen)

        socket.setVisible(false)
        #expect(socket.isOpen)
        #expect(!socket.controlActive)
        socket.setVisible(true)
        await socket.open()
        #expect(socket.isOpen)

        socket.close()
        #expect(!socket.isOpen)
    }

    @Test func revokedDesktopNeverReconnectsOrResumes() async {
        let socket = DesktopSocket()
        let origin = URL(string: "http://localhost:53238")!
        socket.configure(http: HostHTTP(origin: origin, credentials: HostCredentials(accessURL: origin, bearer: "fixture")))
        socket.revoke()
        socket.close()
        socket.handleLifecycle(isBackground: true)
        socket.handleLifecycle(isBackground: false)
        await socket.open()
        #expect(socket.state == .revoked)
        #expect(socket.image == nil)
        #expect(socket.displays.isEmpty)
        #expect(!socket.controlActive)
    }

    @Test func controlCannotBeEnabledBeforeStreamOrWithoutPermission() {
        let socket = DesktopSocket()
        socket.setControlActive(true)
        socket.send(.pointer(display: "1", u: 0.5, v: 0.5))
        socket.send(.text("fixture"))
        #expect(!socket.controlActive)
        #expect(socket.state == .idle)
    }

    @Test func backgroundPausesAnIdleDesktopWithoutStartingATransport() {
        let socket = DesktopSocket()
        socket.handleLifecycle(isBackground: true)
        #expect(socket.state == .paused)
        #expect(!socket.controlActive)
        socket.handleLifecycle(isBackground: false)
        // The tool was not visible: foreground must not create a desktop stream.
        #expect(socket.state == .paused)
        socket.close()
        #expect(socket.state == .idle)
    }

    @Test(arguments: ["DESKTOP_DISABLED", "CONTROL_DISABLED", "SCREEN_PERMISSION_REQUIRED", "INPUT_PERMISSION_REQUIRED", "SCREEN_UNSUPPORTED", "DISPLAY_NOT_FOUND"])
    func desktopHTTPPolicyFailuresRetainTheirStableCode(_ code: String) throws {
        let data = try WireJSON.data(from: ["code": code, "error": "fixture"])
        let error = HostHTTP.desktopResponseError(statusCode: 403, data: data)
        guard case .ipc(_, let actualCode) = error else {
            Issue.record("A desktop policy failure became a credential failure")
            return
        }
        #expect(actualCode == code)
    }

    @Test func desktopOnlyStopMapsToDisconnectedNotRevocation() {
        #expect(DesktopIssue(code: "DESKTOP_STOPPED") == .disconnected)
        let failure = HostHTTP.desktopResponseError(statusCode: 403, data: Data(#"{"code":"DESKTOP_STOPPED"}"#.utf8))
        if case .ipc(_, let code) = failure { #expect(code == "DESKTOP_STOPPED") }
        else { Issue.record("Desktop-only stop must not be a credential failure") }
    }

    @Test func desktopHTTPAccessFailuresStillUseSharedRevocationAndScopeMapping() {
        let revoked = HostHTTP.desktopResponseError(statusCode: 401, data: Data(#"{"code":"DEVICE_REVOKED"}"#.utf8))
        if case .deviceRevoked = revoked {} else { Issue.record("Revocation identity lost") }
        let forbidden = HostHTTP.desktopResponseError(statusCode: 403, data: Data(#"{"code":"FORBIDDEN","capability":"screen.control"}"#.utf8))
        if case .forbidden(let scope) = forbidden { #expect(scope == "screen.control") }
        else { Issue.record("Scope denial identity lost") }
        let rejected = HostHTTP.desktopResponseError(statusCode: 401, data: Data())
        if case .rePairingRequired = rejected {} else { Issue.record("Unauthorized rejection must require pairing") }
    }

    @Test func workspaceRevocationLatchesDesktopWithoutChangingTerminalGeometryOrPty() async {
        let session = WorkspaceSession(accessURL: URL(string: "http://localhost:53239")!, bearer: "fixture")
        session.terminalSurfaceVisible = true
        session.terminals.geometryActive = true
        let pty = LiveTerminal(id: "desktop-existing-pty", claim: "existing-claim", lastSeq: 17,
                               cols: 83, rows: 25, title: "running", owned: true)
        session.terminals.terminals = [pty]
        session.terminals.activeId = pty.id
        HostError.deviceRevoked.publishAccessFailure(origin: session.origin)
        #expect(session.phase == .revoked)
        #expect(session.desktopSocket.state == .revoked)
        session.stop()
        session.handleScene(isBackground: true)
        session.handleScene(isBackground: false)
        await session.desktopSocket.open()
        #expect(session.desktopSocket.state == .revoked)
        #expect(session.terminalSurfaceVisible)
        #expect(session.terminals.geometryActive)
        #expect(session.terminals.terminals == [pty])
        #expect(session.terminals.activeId == pty.id)
    }

    @Test func delayEstimatorDecaysToZeroWhenStreamIsIdle() {
        let box = DesktopDelayEstimatorBox()
        // Baseline OWD 50 ms, then a 450 ms queue spike.
        box.record(ts: 1_000, arrivalMs: 1_050)
        box.record(ts: 1_100, arrivalMs: 1_600)
        box.record(ts: 1_200, arrivalMs: 1_750)
        let active = box.snapshot(nowMs: 1_800)
        #expect((active?.queueMs ?? 0) > 100)
        // After 1.5 s with no new frames, report drained (0, 0) so ABR recovers.
        let idle = box.snapshot(nowMs: 1_750 + DesktopDelayEstimator.idleDecayMs + 100)
        #expect(idle?.queueMs == 0)
        #expect(idle?.trendMs == 0)
    }

    @Test func transientReconnectAndTabSwitchKeepDesiredControlAndAutoResume() {
        let socket = DesktopSocket()
        socket.setPreviewVisible(true)
        socket.setPreviewInfo(DesktopInfo(
            supported: true, viewEnabled: true, controlEnabled: true,
            permissions: .init(screenRecording: true, accessibility: true),
            displays: [], codecs: ["jpeg"], streamFeatures: nil, desktopCapsVersion: 1,
            hostState: nil, wakeTarget: nil))
        socket.setPreviewState(.streaming)

        let arm = socket.applyUserControlRequest(true, canEnableControl: true)
        #expect(arm == .activateControl(autoResumed: false))
        #expect(socket.desiredControlActive)
        #expect(socket.controlActive)

        // Simulate transient reconnect (.streaming -> .reconnecting -> .streaming).
        socket.suspendControl()
        socket.setPreviewState(.reconnecting)
        let duringReconnect = socket.reconcileControlPersistence(.init(
            canEnableControl: false,
            controlActive: socket.controlActive,
            deviceAllowsControl: true,
            hostControlEnabled: socket.controlEnabled,
            accessibilityGranted: socket.info?.permissions.accessibility ?? false,
            connectionState: socket.state,
            hostBlocksFrames: false,
            issue: socket.issue
        ), reason: "reconnect")
        #expect(duringReconnect == .none)
        #expect(!socket.controlActive)
        #expect(socket.desiredControlActive)

        socket.setPreviewState(.streaming)
        let afterReconnect = socket.reconcileControlPersistence(.init(
            canEnableControl: true,
            controlActive: socket.controlActive,
            deviceAllowsControl: true,
            hostControlEnabled: socket.controlEnabled,
            accessibilityGranted: socket.info?.permissions.accessibility ?? false,
            connectionState: socket.state,
            hostBlocksFrames: false,
            issue: socket.issue
        ), reason: "reconnect_restored")
        #expect(afterReconnect == .activateControl(autoResumed: true))
        #expect(socket.controlActive)
        #expect(socket.desiredControlActive)

        // Simulate switching to another tab (setVisible(false)) and returning.
        socket.setVisible(false)
        #expect(!socket.controlActive)
        #expect(socket.desiredControlActive)

        socket.setVisible(true)
        let afterTabReturn = socket.reconcileControlPersistence(.init(
            canEnableControl: true,
            controlActive: socket.controlActive,
            deviceAllowsControl: true,
            hostControlEnabled: socket.controlEnabled,
            accessibilityGranted: socket.info?.permissions.accessibility ?? false,
            connectionState: socket.state,
            hostBlocksFrames: false,
            issue: socket.issue
        ), reason: "tab_return")
        #expect(afterTabReturn == .activateControl(autoResumed: true))
        #expect(socket.controlActive)
        #expect(socket.desiredControlActive)
    }

    @Test func explicitWatchCloseAndRevokeClearDesiredControlPermanently() {
        let socket = DesktopSocket()
        socket.setPreviewVisible(true)
        socket.setPreviewInfo(DesktopInfo(
            supported: true, viewEnabled: true, controlEnabled: true,
            permissions: .init(screenRecording: true, accessibility: true),
            displays: [], codecs: ["jpeg"], streamFeatures: nil, desktopCapsVersion: 1,
            hostState: nil, wakeTarget: nil))
        socket.setPreviewState(.streaming)

        #expect(socket.applyUserControlRequest(true, canEnableControl: true) == .activateControl(autoResumed: false))
        #expect(socket.controlActive)
        #expect(socket.desiredControlActive)

        // Explicit Watch tap clears desiredControlActive and stops auto-resume.
        #expect(socket.applyUserControlRequest(false, canEnableControl: true) == .relinquishControl)
        #expect(!socket.controlActive)
        #expect(!socket.desiredControlActive)
        #expect(socket.reconcileControlPersistence(.init(
            canEnableControl: true,
            controlActive: socket.controlActive,
            connectionState: socket.state
        ), reason: "after_watch") == .none)
        #expect(!socket.controlActive)

        // Re-arm then host blocks frames: must clear desiredControlActive.
        #expect(socket.applyUserControlRequest(true, canEnableControl: true) == .activateControl(autoResumed: false))
        #expect(socket.reconcileControlPersistence(.init(
            canEnableControl: false,
            controlActive: socket.controlActive,
            connectionState: socket.state,
            hostBlocksFrames: true
        ), reason: "host_locked") == .relinquishControl)
        #expect(!socket.controlActive)
        #expect(!socket.desiredControlActive)

        // Re-arm then revoke: must clear desiredControlActive.
        #expect(socket.applyUserControlRequest(true, canEnableControl: true) == .activateControl(autoResumed: false))
        socket.revoke()
        #expect(!socket.controlActive)
        #expect(!socket.desiredControlActive)
    }
}
