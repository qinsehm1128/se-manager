import CoreGraphics
import CoreMedia
import CoreVideo
import Foundation

/// One rendered desktop frame crossing worker -> socket -> canvas. Video
/// frames carry the decoded pixel buffer inside a `CMSampleBuffer` so the
/// canvas can enqueue it straight into AVSampleBufferDisplayLayer with zero
/// CPU memcpy; JPEG tiles still composite into a plain `CGImage`.
nonisolated enum DesktopRenderedFrame: @unchecked Sendable {
    case sampleBuffer(CMSampleBuffer, size: CGSize)
    case image(CGImage)

    var size: CGSize {
        switch self {
        case .sampleBuffer(_, let size): return size
        case .image(let image): return CGSize(width: image.width, height: image.height)
        }
    }

    /// The composited bitmap for JPEG frames; nil while video is streaming.
    var cgImage: CGImage? {
        if case .image(let image) = self { return image }
        return nil
    }

    var isVideo: Bool {
        if case .sampleBuffer = self { return true }
        return false
    }

    /// One-shot CPU copy for screenshots/crops. Never on the live render path.
    func snapshotCGImage() -> CGImage? {
        switch self {
        case .image(let image): return image
        case .sampleBuffer(let buffer, _):
            guard let pixelBuffer = CMSampleBufferGetImageBuffer(buffer) else { return nil }
            return DesktopH264Decoder.cgImage(from: pixelBuffer)
        }
    }
}

/// Per-window receive statistics feeding the 500 ms closed-loop ABR report.
/// Lives behind a lock so the socket's timer can read and reset it without
/// hopping onto the worker actor for every packet.
///
/// Loss is accounted over the last `reorderWindow` sequence numbers, not from
/// the last one seen. The datagram path delivers repeats (an FEC repair, then
/// its original) and late frames, and a `seq > lastSeq + 1` rule turned every
/// one of them into a gap that nothing closed: the reordered frame was counted
/// lost, then moved `lastSeq` back so the next frame counted its neighbour
/// lost again. A link with no wire loss reported heavy loss every window, and
/// the host, which only ramps on `loss < 2%`, sat at the frame rate it had cut.
/// A frame is lost once: when the window passes it unarrived, or at report
/// time once it has been missing for `lossConfirmMs`. A late frame is
/// received, never lost; a repeat is nothing.
nonisolated final class DesktopReceiveStatsBox: @unchecked Sendable {
    struct Snapshot: Equatable, Sendable {
        var ackedSeq: UInt64 = 0
        var receivedFrames: UInt64 = 0
        var lostFrames: UInt64 = 0
        /// RFC3550-style interarrival jitter estimate in milliseconds.
        var jitterMs: Double = 0
        var rttMs: Int = 0
        /// Delay-driven ABR inputs (RV-005); nil until the first `ts` sample.
        var queueMs: Int?
        var trendMs: Int?
        /// LTR tokens decoded since the last report, pending acknowledgement.
        var ltrAcks: [UInt64] = []
        /// Never on the wire: repeats (FEC repair and original) and frames that
        /// arrived after their gap had already been reported lost.
        var duplicateFrames: UInt64 = 0
        var lateFrames: UInt64 = 0
    }

    /// Sequence numbers behind the newest that may still arrive and close
    /// their gap: about a second at 60 fps, past any FEC or relay reorder.
    nonisolated static let reorderWindow: UInt64 = 64
    /// A gap younger than this at report time waits for the next window.
    nonisolated static let lossConfirmMs: Double = 250
    /// A forward jump wider than this is a sequence re-base (a new stream the
    /// worker was not told about), not thousands of lost frames.
    nonisolated static let rebaseGap: UInt64 = 4_096

    private struct Slot {
        let seq: UInt64
        /// Arrival time of the frame that opened the slot: the gap's age.
        let openedMs: Double
        var received = false
        /// Already accounted for in a report: received then, or reported lost.
        var settled = false
    }

    private let lock = NSLock()
    private var ackedSeq: UInt64 = 0
    private var received: UInt64 = 0
    private var lost: UInt64 = 0
    private var duplicates: UInt64 = 0
    private var late: UInt64 = 0
    private var jitterMs: Double = 0
    private var lastArrivalMs: Double?
    /// One slot per `seq % reorderWindow`; nil while the frame is unseen.
    private var ring: [Slot?] = .init(repeating: nil, count: 64)
    private var highestSeq: UInt64?
    /// Lowest sequence the window has ever covered: positions below it never
    /// existed (a stream may start anywhere) and are not losses.
    private var windowFloor: UInt64 = 0

    /// Pure accounting for one arrived video/JPEG frame; called on the worker.
    func recordArrival(seq: UInt64, atMs now: Double) {
        lock.lock()
        defer { lock.unlock() }
        guard admit(seq: seq, atMs: now) else { return }
        if seq > ackedSeq || ackedSeq == 0 { ackedSeq = seq }
        received += 1
        if let before = lastArrivalMs {
            let interval = now - before
            if let previousInterval = pendingInterval {
                let deviation = abs(interval - previousInterval)
                jitterMs += (deviation - jitterMs) / 16
            }
            pendingInterval = interval
        }
        lastArrivalMs = now
    }

    /// Whether the frame counts as received in this window (a repeat or a
    /// frame already reported lost does not).
    private func admit(seq: UInt64, atMs now: Double) -> Bool {
        guard let high = highestSeq else {
            highestSeq = seq
            windowFloor = seq
            ring[index(seq)] = Slot(seq: seq, openedMs: now, received: true, settled: true)
            return true
        }
        if seq > high {
            let advance = seq - high
            if advance > Self.rebaseGap {
                resetSequence()
                windowFloor = seq
            } else if advance >= Self.reorderWindow {
                // The old window leaves whole: its open frames are lost, and so
                // is everything that existed between it and the new one.
                lost += openSlots()
                let newestOutside = seq - Self.reorderWindow
                let firstExisting = max(high &+ 1, windowFloor)
                if newestOutside >= firstExisting { lost += newestOutside - firstExisting + 1 }
                ring = .init(repeating: nil, count: 64)
                for s in (seq - Self.reorderWindow + 1)..<seq {
                    ring[index(s)] = Slot(seq: s, openedMs: now)
                }
            } else {
                lost += settleFallOut(newest: high, to: seq)
                for s in (high + 1)..<seq { ring[index(s)] = Slot(seq: s, openedMs: now) }
            }
            highestSeq = seq
            ring[index(seq)] = Slot(seq: seq, openedMs: now, received: true, settled: true)
            return true
        }
        // At or behind the newest frame: late, repeated, or too old to matter.
        if high - seq >= Self.reorderWindow {
            late += 1
            return false
        }
        let i = index(seq)
        guard var slot = ring[i], slot.seq == seq else {
            ring[i] = Slot(seq: seq, openedMs: now, received: true, settled: true)
            return true
        }
        if slot.received {
            duplicates += 1
            return false
        }
        slot.received = true
        ring[i] = slot
        if slot.settled {
            // Its gap went out in an earlier report; do not dilute this one.
            late += 1
            return false
        }
        return true
    }

    /// Open slots of the window that is being left behind.
    private func openSlots() -> UInt64 {
        UInt64(ring.lazy.filter { slot in
            slot.map { !$0.received && !$0.settled } ?? false
        }.count)
    }

    /// The frames leaving the window when the newest moves from `newest` to
    /// `to` are lost unless they arrived or were already reported.
    private func settleFallOut(newest high: UInt64, to seq: UInt64) -> UInt64 {
        guard seq > Self.reorderWindow else { return 0 }
        let last = seq - Self.reorderWindow
        let first = max(high >= Self.reorderWindow ? high - Self.reorderWindow + 1 : 0, windowFloor)
        guard last >= first else { return 0 }
        var count: UInt64 = 0
        for s in first...last {
            let accounted = ring[index(s)].map { $0.seq == s && ($0.received || $0.settled) } ?? false
            if !accounted { count += 1 }
        }
        return count
    }

    private func index(_ seq: UInt64) -> Int { Int(seq & (Self.reorderWindow - 1)) }

    private func resetSequence() {
        ring = .init(repeating: nil, count: 64)
        highestSeq = nil
    }

    /// A new stream or meta restarts the host's sequence numbers: its first
    /// frame is a baseline, not a late frame of the old stream, and a
    /// straggler of the old stream is too old to matter instead of a gap of
    /// thousands. The window counters stay: they describe frames that did
    /// arrive before the restart.
    func resetStream() {
        lock.lock()
        defer { lock.unlock() }
        resetSequence()
        ackedSeq = 0
        lastArrivalMs = nil
        pendingInterval = nil
    }

    /// Marks a frame fully processed (decoded or composited); ackedSeq follows it.
    func recordCompletion(seq: UInt64) {
        lock.lock()
        defer { lock.unlock() }
        if seq > ackedSeq || ackedSeq == 0 { ackedSeq = seq }
    }

    private var pendingInterval: Double?
    /// Tokens of decoded LTR frames not yet reported to the host.
    private var pendingLTRAcks: [UInt64] = []

    /// A decoded frame carrying an `ltr` token: remember it for the next stats
    /// report so the host knows this phone holds that reference.
    func recordLTRAck(_ token: UInt64) {
        lock.lock()
        defer { lock.unlock() }
        if !pendingLTRAcks.contains(token) { pendingLTRAcks.append(token) }
    }

    /// Drops tokens the host can no longer use (stream restart, display switch,
    /// reconfigure): the host must not refresh against a reference this phone
    /// has already discarded (RV-010).
    func clearLTRAcks() {
        lock.lock()
        defer { lock.unlock() }
        pendingLTRAcks.removeAll()
    }

    /// Returns the window counters and zeroes received/lost for the next window.
    /// Gaps still open at report time are lost once older than `lossConfirmMs`;
    /// younger ones may still close and wait for the next window.
    func takeWindow(rttMs: Int, nowMs: Double = ProcessInfo.processInfo.systemUptime * 1000) -> Snapshot {
        lock.lock()
        defer { lock.unlock() }
        for i in ring.indices {
            guard let slot = ring[i], !slot.received, !slot.settled,
                  nowMs - slot.openedMs >= Self.lossConfirmMs else { continue }
            lost += 1
            ring[i]?.settled = true
        }
        let snapshot = Snapshot(ackedSeq: ackedSeq, receivedFrames: received,
                                lostFrames: lost, jitterMs: jitterMs, rttMs: rttMs,
                                ltrAcks: pendingLTRAcks, duplicateFrames: duplicates,
                                lateFrames: late)
        received = 0
        lost = 0
        duplicates = 0
        late = 0
        pendingLTRAcks.removeAll()
        return snapshot
    }

    /// Wire JSON for the `{"type":"stats",...}` ABR report. The new fields
    /// only appear for a host that advertised them in `meta.features`;
    /// everything else stays byte-for-byte the legacy report (old hosts reject
    /// unknown keys).
    static func payload(_ snapshot: Snapshot, features: Set<DesktopStreamFeature> = []) -> [String: Any] {
        var payload: [String: Any] = [
            "type": "stats",
            "ackedSeq": snapshot.ackedSeq,
            "lostFrames": snapshot.lostFrames,
            "receivedFrames": snapshot.receivedFrames,
            "jitterMs": Int(snapshot.jitterMs.rounded()),
            "rttMs": snapshot.rttMs,
        ]
        if features.contains(.ltr), !snapshot.ltrAcks.isEmpty {
            payload["ltrAcks"] = snapshot.ltrAcks
        }
        if features.contains(.delayAbr), let queueMs = snapshot.queueMs, let trendMs = snapshot.trendMs {
            payload["queueMs"] = queueMs
            payload["trendMs"] = trendMs
        }
        return payload
    }
}

/// Bounded, lock-guarded packet queue between the transport receive sites and
/// the frame worker's actor.
///
/// Replaces `AsyncStream.makeStream(bufferingPolicy: .bufferingNewest(1))`,
/// which kept exactly one pending packet of any kind: a 60 fps burst of two
/// or three frames therefore discarded the P-frames in the middle, and
/// `DesktopH264Continuity` saw a sequence gap and asked the host for a
/// recovery frame — packet loss manufactured on the phone itself.
///
/// Policy:
///   * Video (H.264 / HEVC): strict FIFO up to `videoCapacity`, so a normal
///     burst (2–10 frames) is decoded in order with zero loss. Only a true
///     overflow (the consumer stalled for 16 frames) evicts, and it evicts
///     the frames made obsolete by the newest keyframe/recovery frame still
///     queued (they would be re-anchored by it anyway). An all-delta queue
///     loses its oldest batch and counts the overflow: the decoder then sees
///     a single gap and asks for one recovery instead of a storm.
///   * JPEG tiles: newest wins, capacity 1 — unchanged semantics (the
///     composite is a delta on the last key; queueing several only adds lag).
///   * Anything else (unknown type, malformed header): treated like JPEG so a
///     bad packet can never fill the video FIFO.
nonisolated final class DesktopPacketQueue: @unchecked Sendable {
    enum Kind: Sendable {
        /// H.264 / HEVC NAL unit: order matters, never coalesce.
        case video
        /// Self-contained or newest-wins payload (JPEG key/tiles, unknown).
        case standalone
    }

    struct Entry: Sendable {
        let job: DesktopFrameWorker.Job
        let kind: Kind
        /// Keyframe or LTR recovery frame: a decode ancestry root.
        let anchors: Bool
    }

    static let videoCapacity = 16
    /// Delta frames an all-delta overflow evicts at once, for headroom.
    static let overflowBatch = 4

    private let lock = NSLock()
    private var video: [Entry] = []
    private var standalone: Entry?
    private var finished = false
    private var overflowDrops = 0

    var isFinished: Bool { lock.withLock { finished } }
    var pendingCount: Int { lock.withLock { video.count + (standalone == nil ? 0 : 1) } }
    /// Frames evicted by a hard-cap overflow since creation; zero in normal flow.
    var overflowDropCount: Int { lock.withLock { overflowDrops } }

    /// `false` once finished; otherwise the entry is queued (`true`).
    func enqueue(_ entry: Entry) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard !finished else { return false }
        switch entry.kind {
        case .standalone:
            standalone = entry
        case .video:
            if video.count >= Self.videoCapacity { evictForOverflow() }
            video.append(entry)
        }
        return true
    }

    /// Removes and returns everything queued: the standalone slot first (it
    /// is the newest complete state), then the video FIFO in arrival order.
    func takeAll() -> [Entry] {
        lock.lock()
        defer { lock.unlock() }
        var entries: [Entry] = []
        if let standalone { entries.append(standalone); self.standalone = nil }
        entries.append(contentsOf: video)
        video.removeAll(keepingCapacity: true)
        return entries
    }

    /// Marks the queue terminal; already queued packets stay drainable.
    func finish() {
        lock.lock()
        defer { lock.unlock() }
        finished = true
    }

    /// Hard-cap overflow. Prefers the frames made obsolete by the newest
    /// keyframe/recovery frame still queued; an all-delta queue loses its
    /// oldest batch so the decoder sees one gap (one recovery request) and
    /// the queue gains headroom before the next overflow.
    private func evictForOverflow() {
        if let anchor = video.lastIndex(where: \.anchors), anchor > 0 {
            overflowDrops += anchor
            video.removeFirst(anchor)
            return
        }
        let batch = min(Self.overflowBatch, video.count)
        overflowDrops += batch
        video.removeFirst(batch)
    }

    // MARK: Header-only classification

    private struct Header: Decodable {
        let type: String
        let key: Bool?
        let recovery: Bool?
    }

    /// Classifies a wire packet from its JSON header alone (no payload copy):
    /// a video packet carries `type` = codec tag, everything else is standalone.
    static func probe(_ data: Data, generation: Int) -> Entry {
        let job = DesktopFrameWorker.Job(data: data, generation: generation)
        guard let header = decodeHeader(data),
              let codec = DesktopCodec(rawValue: header.type), codec != .jpeg else {
            return Entry(job: job, kind: .standalone, anchors: false)
        }
        return Entry(job: job, kind: .video, anchors: header.key == true || header.recovery == true)
    }

    private static func decodeHeader(_ data: Data) -> Header? {
        guard data.count >= 4, data.count <= DesktopPacket.maxPacketBytes else { return nil }
        let bytes = [UInt8](data.prefix(4))
        let length = UInt32(bytes[0]) << 24 | UInt32(bytes[1]) << 16
            | UInt32(bytes[2]) << 8 | UInt32(bytes[3])
        guard length > 0, length <= DesktopPacket.maxHeaderBytes,
              Int(length) <= data.count - 4 else { return nil }
        let headerData = Data(data.dropFirst(4).prefix(Int(length)))
        return try? JSONDecoder().decode(Header.self, from: headerData)
    }
}

/// One serial compositor and a bounded FIFO of raw packets (video in order,
/// JPEG newest wins), not an unbounded Task per frame. Replacing a JPEG delta
/// may break ancestry: the compositor then requests a keyframe instead of ever
/// drawing an incomplete desktop. A keyframe replaces any pending work and
/// establishes a new sequence baseline.
actor DesktopFrameWorker {
    nonisolated struct Job: Sendable {
        let data: Data
        let generation: Int
    }

    nonisolated struct Update: Sendable {
        let generation: Int
        let display: String
        let sequence: UInt64?
        let frame: DesktopRenderedFrame?
        let needsKeyframe: Bool
        /// Codec that exhausted its three-strike budget; the socket drops down
        /// one tier (hevc -> h264 -> jpeg) and restarts the stream.
        let fallbackFromCodec: DesktopCodec?
        /// LTR repair request while the stream is broken (already rate limited).
        let recovery: DesktopRecoveryBackoff.Request?
        /// `ltr` token of the decoded frame, to be acknowledged in `stats`.
        let ltrToken: UInt64?

        init(generation: Int, display: String, sequence: UInt64?, frame: DesktopRenderedFrame?,
             needsKeyframe: Bool, fallbackFromCodec: DesktopCodec? = nil,
             recovery: DesktopRecoveryBackoff.Request? = nil, ltrToken: UInt64? = nil) {
            self.generation = generation
            self.display = display
            self.sequence = sequence
            self.frame = frame
            self.needsKeyframe = needsKeyframe
            self.fallbackFromCodec = fallbackFromCodec
            self.recovery = recovery
            self.ltrToken = ltrToken
        }
    }

    // Only admission metadata crosses executors. The actor is its sole writer;
    // synchronous raw enqueue checks it *before* an awaited meta can open the
    // fence. Otherwise a pre-meta packet could be buffered and decoded too late.
    private nonisolated final class Admission: @unchecked Sendable {
        private let lock = NSLock()
        private var generation = 0
        private var ready = false
        private var visible = true

        func set(generation: Int, ready: Bool) {
            lock.lock()
            defer { lock.unlock() }
            self.generation = generation
            self.ready = ready
        }

        /// RV-004: a hidden tab admits nothing, so no packet is decoded, JPEG
        /// composited or published while the owner is not showing this stream.
        /// Generation and readiness are untouched: the transport and the host's
        /// sequence numbers keep running behind the gate.
        func setVisible(_ visible: Bool) {
            lock.lock()
            defer { lock.unlock() }
            self.visible = visible
        }

        var isVisible: Bool {
            lock.lock()
            defer { lock.unlock() }
            return visible
        }

        /// Whether a frame would be admitted right now (stream acknowledged
        /// and owner showing it), for the transport receive sites that sample
        /// before `submit` can reject a frame.
        var admits: Bool {
            lock.lock()
            defer { lock.unlock() }
            return ready && visible
        }

        func accepts(_ generation: Int) -> Bool {
            lock.lock()
            defer { lock.unlock() }
            return ready && visible && self.generation == generation
        }
    }

    private nonisolated let admission = Admission()
    /// Bounded packet queue (video FIFO, JPEG newest-wins) plus one wake-up
    /// signal per batch. Replaces `AsyncStream(bufferingNewest(1))`, whose
    /// single slot discarded the middle P-frames of every 60 fps burst.
    private nonisolated let packets = DesktopPacketQueue()
    private nonisolated let wakeContinuation: AsyncStream<Void>.Continuation
    private let wake: AsyncStream<Void>
    private let compositor: DesktopFrameCompositor
    private var decoders: [DesktopCodec: DesktopH264Decoder] = [:]
    /// Whether the host advertised `ltr`; latched here so a decoder created
    /// after the meta still gets it. Written off-actor, so locked.
    private nonisolated let recoveryFlag = Flag()
    private nonisolated final class Flag: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        func set(_ value: Bool) { lock.withLock { self.value = value } }
        func get() -> Bool { lock.withLock { value } }
    }
    private nonisolated let stats = DesktopReceiveStatsBox()
    /// Queueing-delay estimator fed at transport receive (RV-005), never from
    /// this actor: sampling after the bounded queue would only see the frames
    /// that survived it and bias the estimate low exactly when the controller
    /// should react.
    nonisolated let delayEstimator = DesktopDelayEstimatorBox()
    private var generation = 0
    private var selectedDisplay: String?
    private var displayFence = DesktopDisplayFence()
    private var forceJPEG = false
    /// Codecs that already fell back during this stream; their late packets are
    /// dropped silently instead of re-publishing the fallback every frame.
    private var fallbackSent: Set<DesktopCodec> = []
    private var running = false

    init(imageByteBudget: Int = 96 * 1024 * 1024) {
        (wake, wakeContinuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        compositor = DesktopFrameCompositor(imageByteBudget: imageByteBudget)
    }

    private func decoder(for codec: DesktopCodec) -> DesktopH264Decoder {
        if let existing = decoders[codec] { return existing }
        let created = DesktopH264Decoder(codec: codec)
        created.recoveryAllowed = recoveryFlag.get()
        decoders[codec] = created
        return created
    }

    /// Receive-stats access for the socket's 500 ms ABR timer.
    nonisolated func takeStatsWindow(rttMs: Int, nowMs: Double = ProcessInfo.processInfo.systemUptime * 1000) -> DesktopReceiveStatsBox.Snapshot {
        var snapshot = stats.takeWindow(rttMs: rttMs, nowMs: nowMs)
        if let delay = delayEstimator.snapshot(nowMs: nowMs) {
            snapshot.queueMs = delay.queueMs
            snapshot.trendMs = delay.trendMs
        }
        return snapshot
    }

    /// Transport receive sites feed the delay estimator here, off the worker's
    /// queue, before `submit` gets to reject the frame. Frames without a host
    /// `ts` (JPEG, old hosts) are ignored, and so is everything the gate would
    /// not admit: while the owner is hidden the host may still be sending (old
    /// hosts keep streaming into the closed gate), and one such frame as the
    /// first sample after a 529 s resume pinned the 10 s baseline (RV-005).
    nonisolated func recordArrival(_ data: Data, atMs now: Double) {
        guard admission.admits else { return }
        delayEstimator.record(ts: DesktopH264Packet.publishTimestamp(of: data), arrivalMs: now)
    }

    /// Drops LTR tokens the host can no longer use (RV-010).
    nonisolated func clearLTRAcks() { stats.clearLTRAcks() }

    /// Whether the host advertised `ltr`, so a broken stream may ask for a
    /// refresh frame instead of a full IDR. Nonisolated: the socket calls it
    /// synchronously from MainActor; the decoders read it on this actor's next
    /// packet (one per packet, under the lock).
    nonisolated func setRecoveryAllowed(_ allowed: Bool) { recoveryFlag.set(allowed) }

    /// Nonisolated, bounded enqueue only. Returns `true` when the packet was
    /// admitted to the queue (an older packet may have been evicted to make
    /// room — see `DesktopPacketQueue`), `false` when admission rejected it
    /// (hidden owner, stale generation, stream not acknowledged) or the worker
    /// finished. Decoding, JPEG work and CG snapshots happen exclusively
    /// inside run(), on this actor's executor. A hidden owner (RV-004) admits
    /// nothing: the packet is dropped here, before any decode, and the host is
    /// separately asked to pause via `set_visibility`.
    @discardableResult
    nonisolated func submit(_ data: Data, generation: Int) -> Bool {
        guard admission.accepts(generation) else { return false }
        guard packets.enqueue(DesktopPacketQueue.probe(data, generation: generation)) else { return false }
        wakeContinuation.yield(())
        return true
    }

    /// Packets waiting in the queue right now (video FIFO + JPEG slot).
    nonisolated var pendingPacketCount: Int { packets.pendingCount }

    /// Frames evicted by a hard-cap queue overflow; zero under normal bursts.
    nonisolated var overflowDropCount: Int { packets.overflowDropCount }

    /// Gate frame admission and publication on whether the owner is showing
    /// this stream (RV-003 / RV-004). Never touches the generation, the decoders
    /// or the transport: `setVisible(true)` resumes on the next host frame, and
    /// the host forces a keyframe on its own resume (stream.rs set_paused).
    ///
    /// The host pauses on hide and rebuilds its encoder on resume, so `ts` may
    /// restart while frames of the old baseline are still in flight: neither
    /// time baseline may survive the boundary, in either direction. Hidden
    /// frames never reach the estimator (see `recordArrival`); the loss window
    /// restarts on resume because the host's sequence numbers may have moved
    /// on without the phone seeing any of those frames.
    nonisolated func setVisible(_ visible: Bool) {
        admission.setVisible(visible)
        delayEstimator.reset()
        if visible { stats.resetStream() }
    }

    /// Whether the worker currently admits and publishes frames.
    nonisolated var isVisible: Bool { admission.isVisible }

    nonisolated func finish() {
        packets.finish()
        wakeContinuation.finish()
    }

    /// Tokens also change on display selection and transport invalidation, so a
    /// queued old packet cannot seed a new stream even when sequence numbers reset.
    func configure(generation: Int, display: String?, newStream: Bool) -> CGImage? {
        guard generation >= self.generation else { return nil }
        let previousDisplay = selectedDisplay
        self.generation = generation
        admission.set(generation: generation, ready: false)
        selectedDisplay = display
        if newStream {
            forceJPEG = false
            fallbackSent = []
            for decoder in decoders.values { decoder.reset() }
        } else if display != previousDisplay {
            for decoder in decoders.values { decoder.reset() }
        }
        if newStream || display != previousDisplay {
            // Host `ts` and `seq` restart per stream and the long-term
            // references belong to the previous one.
            delayEstimator.reset()
            stats.resetStream()
            stats.clearLTRAcks()
        }
        if newStream || display == nil {
            displayFence.reset()
            compositor.beginStream()
        }
        if let display {
            compositor.selectDisplay(display)
            displayFence.request(display)
            return compositor.image(for: display)
        }
        return nil
    }

    func acknowledge(_ display: String, generation: Int) {
        guard generation == self.generation, displayFence.acknowledge(display) else { return }
        // Cached previews remain useful until this stream's first keyframe.
        // Reset sequence ancestry, but do not synchronously decode on MainActor.
        compositor.beginStream()
        // A new meta can also restart sequence numbers; wait for the new key.
        for decoder in decoders.values { decoder.reset() }
        // Every meta restarts the host's `ts`, its `seq` and its LTR tokens
        // (RV-005, RV-010).
        delayEstimator.reset()
        stats.resetStream()
        stats.clearLTRAcks()
        admission.set(generation: generation, ready: true)
    }

    func run(publish: @escaping @MainActor @Sendable (Update) -> Void) async {
        guard !running else { return }
        running = true
        defer { running = false }
        // One wake-up per batch, then drain the queue in full: draining is
        // what keeps a burst of P-frames intact, because the queue is never
        // asked to coalesce while this actor publishes the previous frame.
        for await _ in wake {
            guard await drain(publish: publish) else { return }
        }
        // The stream ended (finish()): packets enqueued during the last drain
        // (or before run() started) may still be queued — buffered wake-ups are
        // delivered first, and this final drain catches any that were not.
        _ = await drain(publish: publish)
    }

    /// Decodes and publishes every queued packet in arrival order. Returns
    /// `false` when the task was cancelled mid-drain.
    private func drain(publish: @escaping @MainActor @Sendable (Update) -> Void) async -> Bool {
        for entry in packets.takeAll() {
            guard !Task.isCancelled else { return false }
            // Visibility may have flipped while this job was queued: the gate is
            // re-read on the actor so a frame buffered before hide is not decoded.
            guard admission.isVisible else { continue }
            guard entry.job.generation == generation, let display = selectedDisplay else { continue }
            let nowMs = ProcessInfo.processInfo.systemUptime * 1000
            let update = process(entry.job.data, display: display, nowMs: nowMs)
            // This is the only executor hop for a frame. The receiver must also
            // compare the token: selection may change while this hop is queued.
            if let token = update.ltrToken { stats.recordLTRAck(token) }
            await publish(update)
        }
        return true
    }

    /// Decodes one raw packet on the actor. A stream never mixes both codecs;
    /// JPEG is tried first as before so a non-JPEG header fails fast on `type`.
    private func process(_ data: Data, display: String, nowMs: Double) -> Update {
        if let packet = try? DesktopPacket.decode(data) {
            stats.recordArrival(seq: packet.seq, atMs: nowMs)
            return applyJPEG(packet, display: display)
        }
        if let packet = try? DesktopH264Packet.decode(data) {
            stats.recordArrival(seq: packet.seq, atMs: nowMs)
            return applyVideo(packet, display: display)
        }
        return Update(generation: generation, display: display, sequence: nil,
                      frame: nil, needsKeyframe: true)
    }

    private func applyJPEG(_ packet: DesktopPacket, display: String) -> Update {
        guard packet.display == display, displayFence.accepts(packet.display) else {
            return updateWithoutFrame(display: display)
        }
        do {
            guard try compositor.apply(packet) else {
                return updateWithoutFrame(display: display)
            }
            stats.recordCompletion(seq: packet.seq)
            let image = compositor.image(for: display)
            return Update(generation: generation, display: display, sequence: packet.seq,
                          frame: image.map { .image($0) }, needsKeyframe: false)
        } catch {
            return Update(generation: generation, display: display, sequence: nil,
                          frame: nil, needsKeyframe: true)
        }
    }

    private func applyVideo(_ packet: DesktopH264Packet, display: String) -> Update {
        // A codec that already fell back drops its late packets silently; the
        // restart is in flight and every further fallback report would restart again.
        guard packet.display == display, displayFence.accepts(packet.display) else {
            return updateWithoutFrame(display: display)
        }
        guard !fallbackSent.contains(packet.codec) else {
            return updateWithoutFrame(display: display)
        }
        if packet.codec == .h264, forceJPEG {
            return updateWithoutFrame(display: display)
        }
        let activeDecoder = decoder(for: packet.codec)
        activeDecoder.recoveryAllowed = recoveryFlag.get()
        let outcome = activeDecoder.decode(packet)
        if let frame = outcome.frame {
            if outcome.sessionRebuilt { stats.clearLTRAcks() }
            stats.recordCompletion(seq: packet.seq)
            return Update(generation: generation, display: display, sequence: packet.seq,
                          frame: frame, needsKeyframe: false, ltrToken: packet.ltr)
        }
        if outcome.fallbackToLowerCodec {
            // Silent negotiation fallback: keep the last canvas visible, reset
            // ancestry (the next stream restarts seq) and ask the socket to
            // renegotiate one codec tier lower.
            activeDecoder.disable()
            fallbackSent.insert(packet.codec)
            if packet.codec == .h264 {
                forceJPEG = true
            }
            compositor.beginStream()
            let preview = compositor.image(for: display)
            return Update(generation: generation, display: display, sequence: nil,
                          frame: preview.map { .image($0) }, needsKeyframe: false,
                          fallbackFromCodec: packet.codec)
        }
        return Update(generation: generation, display: display, sequence: nil,
                      frame: nil, needsKeyframe: outcome.requestKeyframe,
                      recovery: outcome.recovery)
    }

    /// Fenced, stale or repeated frame: nothing to publish to the canvas.
    private func updateWithoutFrame(display: String) -> Update {
        Update(generation: generation, display: display, sequence: nil,
               frame: nil, needsKeyframe: false)
    }
}
