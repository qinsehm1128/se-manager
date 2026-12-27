import Foundation

/// Mono caption under the feed: `LAN · 12 ms · 1470×956 · 均衡`. Every field
/// comes from a real sample; unknown values render as `—`, never a guess.
nonisolated enum DesktopSessionCaption {
    /// What the page is waiting for while there is no picture yet.
    static func step(_ phase: DesktopRecovery.Phase) -> String? {
        switch phase {
        case .offline: String(localized: "Waiting for the network…", table: "Connection")
        case .backoff: String(localized: "Retrying soon…", table: "Connection")
        case .metadata: String(localized: "Reading display info…", table: "Connection")
        case .quic, .webSocket: String(localized: "Connecting…", table: "Connection")
        case .auth: String(localized: "Verifying this device…", table: "Connection")
        case .starting: String(localized: "Waiting for the picture…", table: "Connection")
        case .stopped, .streaming: nil
        }
    }

    /// Route and protocol, or nil while neither is known.
    static func link(route: ConnectionTelemetry.RouteKind, carrier: ConnectionTelemetry.TransportKind) -> String? {
        let name = ConnectionAttempt.name(route, carrier)
        return name.isEmpty ? nil : name
    }

    nonisolated struct Parts: Equatable, Sendable {
        var path: String?
        var rttMs: Int?
        var width: Int?
        var height: Int?
        var quality: String?
    }

    static let unknown = "—"
    static let separator = " · "

    /// Path label from a negotiated `path_stats` sample. The host sends a LAN /
    /// Tailnet / P2P / Relay observation at most 1 Hz; stale (>10 s) or missing
    /// samples are unknown, so the badge never claims a path on a guess.
    static func pathLabel(for sample: DesktopCapabilities.PathStats?, nowMs: UInt64?) -> String? {
        guard let sample else { return nil }
        if let observedAtMs = sample.observedAtMs, let nowMs, nowMs >= observedAtMs,
           nowMs - observedAtMs > 10_000 { return nil }
        return sample.kind.label
    }

    /// RTT: a path sample's measured value first (the actual carrier sample),
    /// then the smoothed transport RTT the socket reports to the host ABR.
    static func rttMs(pathSample: DesktopCapabilities.PathStats?, transportRttMs: Int?) -> Int? {
        if let value = pathSample?.rttMs, value > 0 { return value }
        if let value = transportRttMs, value > 0 { return value }
        return nil
    }

    static func text(_ parts: Parts) -> String {
        var fields: [String] = []
        fields.append(parts.path ?? unknown)
        fields.append(parts.rttMs.map { "\($0) ms" } ?? unknown)
        if let width = parts.width, let height = parts.height {
            fields.append("\(width)×\(height)")
        } else {
            fields.append(unknown)
        }
        fields.append(parts.quality ?? unknown)
        return fields.joined(separator: separator)
    }
}
