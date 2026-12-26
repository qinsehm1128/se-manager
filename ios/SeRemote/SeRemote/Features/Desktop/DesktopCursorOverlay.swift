import Foundation
import SwiftUI

/// Lock-free single-value box for the nonisolated transport queue.
nonisolated final class DesktopAtomicBox<Value: Sendable & Equatable>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value

    init(_ value: Value) { self.value = value }

    func load() -> Value { lock.withLock { value } }

    func store(_ newValue: Value) { lock.withLock { value = newValue } }
}

/// Sequencing for `0x17` cursor datagrams (T15). A sample is accepted only when
/// its epoch is the one bound to the current stream (`meta.cursorEpoch`) and its
/// sequence is newer than the last accepted one in that epoch; everything else
/// is a stale or reordered sample and must never move the overlay.
///
/// A lock-guarded reference type: the transport queue calls `accept`, the main
/// actor calls `reset`, and both must see the same sequence state.
nonisolated final class DesktopCursorTracker: @unchecked Sendable {
    nonisolated struct Sample: Equatable, Sendable {
        let epoch: UInt32
        let seq: UInt32
        let u: Double
        let v: Double
        let visible: Bool
        let shape: SeDesktopCursorPacket.Shape
        /// Monotonic clock seconds the sample was accepted; staleness is judged
        /// against this, never against the host's clock.
        let acceptedAt: TimeInterval
    }

    private let lock = NSLock()
    private var epoch: UInt32?
    private var lastSeq: UInt32?

    var currentEpoch: UInt32? { lock.withLock { epoch } }
    var currentSeq: UInt32? { lock.withLock { lastSeq } }

    /// Same serial-number arithmetic as the video reassembler so a `u32`
    /// wraparound at 4 G samples does not freeze the overlay.
    private static func isNewer(_ candidate: UInt32, than current: UInt32) -> Bool {
        candidate != current && candidate &- current != 0 && (candidate &- current) < UInt32.max / 2
    }

    /// Feeds one datagram. `expectedEpoch` is the epoch published in `meta`;
    /// `nil` accepts any epoch (used before the first `meta`).
    func accept(
        _ packet: SeDesktopCursorPacket,
        expectedEpoch: UInt32?,
        now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) -> Sample? {
        lock.withLock {
            if let expectedEpoch, packet.epoch != expectedEpoch { return nil }
            if epoch != packet.epoch {
                epoch = packet.epoch
                lastSeq = nil
            }
            if let lastSeq, !Self.isNewer(packet.seq, than: lastSeq) { return nil }
            lastSeq = packet.seq
            return Sample(epoch: packet.epoch, seq: packet.seq, u: packet.u, v: packet.v,
                          visible: packet.visible, shape: packet.shape, acceptedAt: now)
        }
    }

    /// A sample older than this is treated as "no cursor" and the overlay hides.
    static let staleAfter: TimeInterval = 0.5

    static func isStale(_ sample: Sample, now: TimeInterval) -> Bool {
        !(now >= sample.acceptedAt) || now - sample.acceptedAt > staleAfter
    }

    func reset() {
        lock.withLock {
            epoch = nil
            lastSeq = nil
        }
    }
}

/// Decodes `cursor_state.shape` strings (T6 reliable path) into the same shape
/// enum the datagram path uses, so one overlay draws both.
nonisolated enum DesktopCursorShapeName {
    static let ordered: [String] = [
        "arrow", "iBeam", "crosshair", "pointingHand", "openHand",
        "closedHand", "resizeHorizontal", "resizeVertical",
    ]

    static func shape(fromWire name: String) -> SeDesktopCursorPacket.Shape {
        let index = ordered.firstIndex(of: name) ?? 0
        return SeDesktopCursorPacket.Shape(rawValue: UInt8(index)) ?? .arrow
    }
}
