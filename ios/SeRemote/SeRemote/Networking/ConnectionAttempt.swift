import Foundation

/// The routes and protocols the phone tries while it opens a host. Kept after a
/// failure, so the page can say what was tried and why each one did not work.
nonisolated struct ConnectionAttempt: Equatable, Sendable {
    typealias Route = ConnectionTelemetry.RouteKind
    typealias Carrier = ConnectionTelemetry.TransportKind

    nonisolated enum Stage: Equatable, Sendable {
        case waitingForNetwork, choosing, upgrading, opening, failed
    }

    nonisolated enum Failure: String, Equatable, Sendable {
        case timeout, refused, unreachable, unauthorized, certificate, noResponse

        var title: String {
            switch self {
            case .timeout: String(localized: "Timed out", table: "Connection")
            case .refused: String(localized: "Refused", table: "Connection")
            case .unreachable: String(localized: "Unreachable", table: "Connection")
            case .unauthorized: String(localized: "Not authorized", table: "Connection")
            case .certificate: String(localized: "Certificate mismatch", table: "Connection")
            case .noResponse: String(localized: "No response", table: "Connection")
            }
        }
    }

    nonisolated enum Outcome: Equatable, Sendable {
        case trying
        case reached(ms: Int)
        case failed(Failure)
        /// Another lane won first, so this one was dropped without a verdict.
        case unused

        var logName: String {
            switch self {
            case .trying: "trying"
            case .reached: "reached"
            case .failed(let failure): failure.rawValue
            case .unused: "unused"
            }
        }
    }

    nonisolated struct Lane: Identifiable, Equatable, Sendable {
        let route: Route
        let carrier: Carrier
        fileprivate(set) var outcome = Outcome.trying
        /// Addresses still being probed on this lane.
        fileprivate var pending = 1

        var id: String { "\(route.rawValue)|\(carrier.rawValue)" }
    }

    let startedAt: Date
    private(set) var stage = Stage.waitingForNetwork
    private(set) var lanes: [Lane] = []
    private(set) var selectedID: Lane.ID?

    init(startedAt: Date = .now) {
        self.startedAt = startedAt
    }

    var selected: Lane? { lanes.first { $0.id == selectedID } }

    var status: String {
        switch stage {
        case .waitingForNetwork: return String(localized: "Waiting for the network…", table: "Connection")
        case .choosing: return String(localized: "Choosing a route…", table: "Connection")
        case .upgrading: return String(localized: "Switching to QUIC…", table: "Connection")
        case .opening:
            guard let selected else { return String(localized: "Connecting…", table: "Connection") }
            return String(localized: "Opening over \(Self.name(selected.route, selected.carrier))…", table: "Connection")
        case .failed: return String(localized: "No route worked", table: "Connection")
        }
    }

    /// Short form for the toolbar pill.
    var badge: String {
        guard let selected else { return String(localized: "Choosing…", table: "Connection") }
        return Self.name(selected.route, selected.carrier) + "…"
    }

    static func name(_ route: Route, _ carrier: Carrier) -> String {
        [route == .unknown ? nil : route.title, carrier.title].compactMap { $0 }.joined(separator: " · ")
    }

    /// The route name is written once, on the first of its lanes.
    func startsRoute(_ lane: Lane) -> Bool {
        lanes.first { $0.route == lane.route }?.id == lane.id
    }

    mutating func choose(from targets: [(route: Route, carrier: Carrier)]) {
        stage = .choosing
        selectedID = nil
        lanes = []
        for target in targets {
            if let index = index(target.route, target.carrier) {
                lanes[index].pending += 1
            } else {
                lanes.append(Lane(route: target.route, carrier: target.carrier))
            }
        }
        lanes.sort { Self.rank($0) < Self.rank($1) }
    }

    mutating func report(_ route: Route, _ carrier: Carrier, _ outcome: Outcome) {
        guard let index = index(route, carrier) else { return }
        lanes[index].pending -= 1
        switch (outcome, lanes[index].outcome) {
        case (.reached, .trying), (.reached, .failed):
            lanes[index].outcome = outcome
        case (.reached(let ms), .reached(let best)) where ms < best:
            lanes[index].outcome = outcome
        case (.failed, .trying) where lanes[index].pending <= 0:
            // A lane fails only once every address on it has failed.
            lanes[index].outcome = outcome
        default:
            break
        }
    }

    mutating func select(_ route: Route, _ carrier: Carrier, ms: Int? = nil, stage next: Stage) {
        if index(route, carrier) == nil {
            lanes.append(Lane(route: route, carrier: carrier))
            lanes.sort { Self.rank($0) < Self.rank($1) }
        }
        guard let index = index(route, carrier) else { return }
        if let ms { lanes[index].outcome = .reached(ms: ms) }
        selectedID = lanes[index].id
        stage = next
        dropUndecided()
    }

    mutating func fail() {
        stage = .failed
        dropUndecided()
    }

    private mutating func dropUndecided() {
        for index in lanes.indices where lanes[index].outcome == .trying && lanes[index].id != selectedID {
            lanes[index].outcome = .unused
        }
    }

    private func index(_ route: Route, _ carrier: Carrier) -> Int? {
        lanes.firstIndex { $0.route == route && $0.carrier == carrier }
    }

    private static func rank(_ lane: Lane) -> Int {
        let route = switch lane.route {
        case .lan: 0
        case .tailnet: 1
        case .p2p: 2
        case .relay: 3
        case .unknown: 4
        }
        return route * 2 + (lane.carrier == .quic ? 0 : 1)
    }

    /// Nil for a probe that was cancelled: it has no verdict of its own.
    static func failure(for error: any Error) -> Failure? {
        switch error {
        case is CancellationError:
            return nil
        case let error as URLError:
            switch error.code {
            case .cancelled: return nil
            case .timedOut: return .timeout
            case .cannotConnectToHost: return .refused
            case .secureConnectionFailed, .serverCertificateUntrusted, .serverCertificateHasBadDate: return .certificate
            default: return .unreachable
            }
        case let error as SeQuicTransport.TransportError:
            switch error {
            case .cancelled: return nil
            case .timeout: return .timeout
            case .pinRejected: return .certificate
            case .closed: return .refused
            case .notReady, .badDescriptor, .streamClosed: return .unreachable
            }
        case let error as HostError:
            switch error {
            case .rePairingRequired, .deviceRevoked, .forbidden: return .unauthorized
            case .network, .ipc, .unexpected: return .noResponse
            }
        default:
            return .unreachable
        }
    }
}
