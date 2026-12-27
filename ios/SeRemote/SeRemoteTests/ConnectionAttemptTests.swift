import Foundation
import Testing
@testable import SeRemote

@Suite("Connection attempt")
struct ConnectionAttemptTests {
    private func racing() -> ConnectionAttempt {
        var attempt = ConnectionAttempt()
        attempt.choose(from: [(.relay, .webSocket), (.relay, .quic), (.lan, .webSocket), (.lan, .quic), (.lan, .quic)])
        return attempt
    }

    private func outcome(_ attempt: ConnectionAttempt, _ route: ConnectionAttempt.Route, _ carrier: ConnectionAttempt.Carrier) -> ConnectionAttempt.Outcome? {
        attempt.lanes.first { $0.route == route && $0.carrier == carrier }?.outcome
    }

    @Test func lanesFollowThePreferenceOrderWithoutDuplicates() {
        let attempt = racing()
        #expect(attempt.stage == .choosing)
        #expect(attempt.lanes.map(\.id) == ["LAN|QUIC", "LAN|WS", "Relay|QUIC", "Relay|WS"])
        #expect(attempt.lanes.map { attempt.startsRoute($0) } == [true, false, true, false])
        #expect(attempt.lanes.allSatisfy { $0.outcome == .trying })
    }

    @Test func aLaneFailsOnlyAfterEveryAddressOnItFailed() {
        var attempt = racing()
        attempt.report(.lan, .quic, .failed(.timeout))
        #expect(outcome(attempt, .lan, .quic) == .trying)
        attempt.report(.lan, .quic, .failed(.unreachable))
        #expect(outcome(attempt, .lan, .quic) == .failed(.unreachable))
        attempt.report(.lan, .webSocket, .failed(.refused))
        #expect(outcome(attempt, .lan, .webSocket) == .failed(.refused))
    }

    @Test func theWinnerIsNamedAndLateAnswersDoNotReviveOtherLanes() {
        var attempt = racing()
        #expect(attempt.selected == nil)
        attempt.report(.lan, .webSocket, .failed(.refused))
        attempt.select(.relay, .quic, ms: 86, stage: .opening)
        #expect(attempt.selected?.id == "Relay|QUIC")
        #expect(outcome(attempt, .relay, .quic) == .reached(ms: 86))
        #expect(outcome(attempt, .lan, .quic) == .unused)
        #expect(outcome(attempt, .lan, .webSocket) == .failed(.refused))
        attempt.report(.relay, .webSocket, .reached(ms: 90))
        #expect(outcome(attempt, .relay, .webSocket) == .unused)
        #expect(attempt.status.contains("QUIC"))
        #expect(attempt.badge.contains("QUIC"))
    }

    @Test func switchingToQuicMovesTheSelection() {
        var attempt = ConnectionAttempt()
        attempt.choose(from: [(.lan, .webSocket)])
        attempt.select(.lan, .webSocket, ms: 9, stage: .upgrading)
        #expect(attempt.selected?.carrier == .webSocket)
        attempt.select(.lan, .quic, stage: .opening)
        #expect(attempt.selected?.carrier == .quic)
        #expect(outcome(attempt, .lan, .webSocket) == .reached(ms: 9))
    }

    @Test func reasonsStayReadableAfterAFailure() {
        var attempt = racing()
        attempt.report(.relay, .quic, .failed(.timeout))
        attempt.fail()
        #expect(attempt.stage == .failed)
        #expect(outcome(attempt, .relay, .quic) == .failed(.timeout))
        #expect(outcome(attempt, .lan, .quic) == .unused)
    }

    @Test func errorsMapToAReason() {
        #expect(ConnectionAttempt.failure(for: CancellationError()) == nil)
        #expect(ConnectionAttempt.failure(for: URLError(.cancelled)) == nil)
        #expect(ConnectionAttempt.failure(for: URLError(.timedOut)) == .timeout)
        #expect(ConnectionAttempt.failure(for: URLError(.cannotConnectToHost)) == .refused)
        #expect(ConnectionAttempt.failure(for: SeQuicTransport.TransportError.timeout("connect")) == .timeout)
        #expect(ConnectionAttempt.failure(for: SeQuicTransport.TransportError.pinRejected) == .certificate)
        #expect(ConnectionAttempt.failure(for: HostError.rePairingRequired("")) == .unauthorized)
        #expect(ConnectionAttempt.failure(for: HostError.network("HTTP 502")) == .noResponse)
    }

    @MainActor
    @Test func theToolbarPillNamesTheProtocolWhileConnecting() {
        let telemetry = ConnectionTelemetry()
        telemetry.setTransport(.connecting)
        #expect(telemetry.compactLabel == "…")
        telemetry.beginAttempt()
        telemetry.updateAttempt { $0.select(.relay, .webSocket, ms: 80, stage: .opening) }
        #expect(telemetry.compactLabel.contains("WebSocket"))
        telemetry.endAttempt()
        telemetry.setTransport(.quic)
        #expect(telemetry.compactLabel == "QUIC")
    }

    @MainActor
    @Test func anUnreachableHostReportsWhatWasTried() async throws {
        let session = WorkspaceSession(accessURL: try #require(URL(string: "http://127.0.0.1:9")), bearer: "test")
        await session.start()
        defer { session.stop() }
        guard case .failed = session.phase else {
            Issue.record("expected a failed connection, got \(session.phase)")
            return
        }
        // The last probe reports on its own task.
        for _ in 0..<50 where session.telemetry.attempt?.lanes.first?.outcome != .failed(.refused) {
            try await Task.sleep(for: .milliseconds(20))
        }
        let attempt = try #require(session.telemetry.attempt)
        #expect(attempt.stage == .failed)
        #expect(attempt.lanes.map(\.carrier) == [.webSocket])
        #expect(attempt.lanes.first?.outcome == .failed(.refused))
    }

    @Test func theDesktopNamesItsStepAndLink() {
        #expect(DesktopSessionCaption.link(route: .unknown, carrier: .connecting) == nil)
        #expect(DesktopSessionCaption.link(route: .lan, carrier: .quic)?.hasSuffix("QUIC") == true)
        #expect(DesktopSessionCaption.step(.auth) != nil)
        #expect(DesktopSessionCaption.step(.streaming) == nil)
    }
}
