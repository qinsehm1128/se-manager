import CoreMedia
import Foundation

/// Direct frame delivery from the frame worker to every mounted canvas,
/// bypassing `@Observable` state and SwiftUI's diff entirely.
///
/// Video frames (`DesktopFrameSink.videoFrame`) are enqueued into
/// `AVSampleBufferDisplayLayer` straight from the worker's MainActor hop:
/// no `DesktopSocket.frame` write, no `body` re-evaluation, no
/// `updateUIView`, no `setNeedsLayout()`. `DesktopSocket` only publishes a
/// low-frequency state change (first frame, resolution change, clear, JPEG
/// tile) so SwiftUI still reflects the stream's shape.
///
/// Registration is weak: a canvas that scrolls out of the hierarchy simply
/// disappears from the next delivery without any explicit unregister.
@MainActor
final class DesktopFrameSink {
    /// What a registered canvas wants to receive.
    enum Delivery: Equatable {
        /// A decoded video sample buffer (zero-copy, NV12 IOSurface-backed)
        /// with its monotonic host sequence. The sequence is what every
        /// consumer keys its "never go backwards" guard on.
        case video(CMSampleBuffer, size: CGSize, sequence: UInt64)
        /// A JPEG composite, still low-frequency (3–5 fps tile stream).
        case image(CGImage)
        /// Clear the surface (display switch, disconnect, revoke).
        case clear
    }

    /// The newest video frame this sink has handed out.
    struct VideoFrame {
        let sampleBuffer: CMSampleBuffer
        let size: CGSize
        let sequence: UInt64
    }

    /// Weak registry entry; `id` keeps duplicate registrations distinct.
    private struct Entry {
        let id: UUID
        weak var target: DesktopCanvasUIView?
    }

    private var entries: [Entry] = []
    /// Newest video frame delivered so far. Kept so a canvas that mounts
    /// mid-stream (fullscreen overlay, re-created SwiftUI view) is seeded with
    /// the live picture instead of the socket's frozen observable frame, and
    /// so a stale sequence can never be re-delivered. Reset by `.image` and
    /// `.clear` so a new stream may restart its sequence from zero.
    private(set) var latestVideo: VideoFrame?
    /// Number of frames delivered since the last `resetCounters()`; tests use
    /// this to prove the direct path is the one carrying video frames.
    private(set) var deliveredVideoFrames = 0
    /// Display-link ceiling most recently requested by the socket (ProMotion
    /// 120 Hz on the `.original` tier). Applied to live canvases at once and to
    /// every canvas that registers later.
    private(set) var preferredDisplayRate: Int = 60

    /// Number of live registered canvases (dead weak refs are pruned first).
    var liveTargetCount: Int {
        entries.removeAll { $0.target == nil }
        return entries.count
    }

    @discardableResult
    func register(_ target: DesktopCanvasUIView) -> UUID {
        let id = UUID()
        target.preferredDisplayRate = preferredDisplayRate
        entries.append(Entry(id: id, target: target))
        // A canvas mounting mid-stream starts from the live picture, never
        // from the socket's observable first frame (which is deliberately
        // frozen and may be tens of seconds old).
        if let latestVideo {
            target.enqueueDirectFrame(latestVideo.sampleBuffer, size: latestVideo.size,
                                      sequence: latestVideo.sequence)
        }
        return id
    }

    func unregister(id: UUID) {
        entries.removeAll { $0.id == id }
    }

    /// Propagates the preset's display-link ceiling to every live canvas.
    func applyPreferredDisplayRate(_ rate: Int) {
        let rate = max(60, rate)
        guard rate != preferredDisplayRate else { return }
        preferredDisplayRate = rate
        for entry in entries where entry.target != nil {
            entry.target?.preferredDisplayRate = rate
        }
    }

    /// Delivers one frame to every live canvas. Returns the number of canvases
    /// that actually received it.
    @discardableResult
    func deliver(_ delivery: Delivery) -> Int {
        // The sink owns "what is on screen": a sequence at or below the one
        // already handed out is stale by definition and must not travel.
        if case .video(_, _, let sequence) = delivery,
           let latestVideo, sequence <= latestVideo.sequence {
            return 0
        }
        var delivered = 0
        for entry in entries {
            guard let target = entry.target else { continue }
            switch delivery {
            case .video(let sampleBuffer, let size, let sequence):
                target.enqueueDirectFrame(sampleBuffer, size: size, sequence: sequence)
                deliveredVideoFrames += 1
            case .image(let image):
                target.enqueueDirectImage(image)
            case .clear:
                target.clearDirectFrame()
            }
            delivered += 1
        }
        entries.removeAll { $0.target == nil }
        // Tracked even with zero live canvases, so the next mount is seeded
        // with the newest frame rather than nothing.
        switch delivery {
        case .video(let sampleBuffer, let size, let sequence):
            latestVideo = VideoFrame(sampleBuffer: sampleBuffer, size: size, sequence: sequence)
        case .image, .clear:
            latestVideo = nil
        }
        return delivered
    }

    func resetCounters() { deliveredVideoFrames = 0 }
}

/// Global sink shared by the one desktop socket per workspace and every canvas
/// (main canvas + fullscreen overlay both register their `DesktopCanvasUIView`).
nonisolated enum DesktopFrameSinkRegistry {
    /// MainActor-isolated singleton; accessed only from the main actor.
    @MainActor static let shared = DesktopFrameSink()
}
