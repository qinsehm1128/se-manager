import Foundation
import Testing
@testable import SeRemote

/// Bounded packet queue between transport and the frame worker. Video bursts
/// stay intact and in order (the old `bufferingNewest(1)` slot dropped the
/// middle P-frames of every 60 fps burst and made the phone request recovery
/// for loss it caused itself); JPEG keeps only the newest tile; overflow
/// evicts what the newest anchor obsoletes.
@MainActor
@Suite("Remote desktop packet queue")
struct DesktopPacketQueueTests {
    /// Synthetic H.264 / HEVC wire packet: structurally valid for
    /// `DesktopH264Packet.decode` (AVCC length prefix, parameter-set sizes)
    /// with an undecodable bitstream, so the decoder fails fast per packet.
    private func videoWire(type: String = "h264", seq: UInt64, key: Bool, recovery: Bool = false,
                           display: String = "display-1") throws -> Data {
        let sample: [UInt8] = key ? [0x65, 0x88] : [0x41, 0x9a]
        let parameterSets: [[UInt8]] = key
            ? (type == "hevc" ? [[0x40, 0x01], [0x42, 0x01], [0x44, 0x01]] : [[0x67, 0x42], [0x68, 0xce]])
            : []
        var header: [String: Any] = ["type": type, "display": display, "seq": seq, "w": 64, "h": 64,
                                     "key": key, "ps": parameterSets.map(\.count), "len": sample.count]
        if recovery { header["recovery"] = true }
        let json = try JSONSerialization.data(withJSONObject: header, options: [.sortedKeys])
        let length = UInt32(json.count)
        var data = Data([UInt8((length >> 24) & 255), UInt8((length >> 16) & 255),
                         UInt8((length >> 8) & 255), UInt8(length & 255)])
        data.append(json)
        for set in parameterSets { data.append(contentsOf: set) }
        data.append(contentsOf: [0, 0, 0, UInt8(sample.count)])
        data.append(contentsOf: sample)
        return data
    }

    private func jpegWire(seq: UInt64) throws -> Data {
        let header: [String: Any] = ["type": "tiles", "display": "display-1", "seq": seq, "w": 64, "h": 64,
                                     "tiles": [["x": 0, "y": 0, "w": 64, "h": 64, "len": 1]]]
        let json = try JSONSerialization.data(withJSONObject: header, options: [.sortedKeys])
        let length = UInt32(json.count)
        return Data([UInt8((length >> 24) & 255), UInt8((length >> 16) & 255),
                     UInt8((length >> 8) & 255), UInt8(length & 255)]) + json + Data([0])
    }

    /// A queue entry whose payload is just its sequence number (1...255), so
    /// order is observable without decoding anything.
    private func entry(_ seq: Int, _ kind: DesktopPacketQueue.Kind, anchors: Bool = false) -> DesktopPacketQueue.Entry {
        DesktopPacketQueue.Entry(job: DesktopFrameWorker.Job(data: Data([UInt8(seq)]), generation: 1),
                                 kind: kind, anchors: anchors)
    }

    private func seqs(_ entries: [DesktopPacketQueue.Entry]) -> [Int] {
        entries.map { Int($0.job.data[0]) }
    }

    @Test func videoBurstKeepsEveryFrameInArrivalOrder() {
        let queue = DesktopPacketQueue()
        for seq in 1...16 {
            #expect(queue.enqueue(entry(seq, .video, anchors: seq == 1)))
        }
        #expect(queue.pendingCount == DesktopPacketQueue.videoCapacity)
        #expect(queue.overflowDropCount == 0)
        #expect(seqs(queue.takeAll()) == Array(1...16))
        #expect(queue.pendingCount == 0)
    }

    @Test func allDeltaOverflowEvictsTheOldestBatchAndCountsIt() {
        let queue = DesktopPacketQueue()
        for seq in 1...16 { _ = queue.enqueue(entry(seq, .video)) }
        #expect(queue.enqueue(entry(17, .video)))
        #expect(queue.overflowDropCount == DesktopPacketQueue.overflowBatch)
        #expect(queue.pendingCount == DesktopPacketQueue.videoCapacity - DesktopPacketQueue.overflowBatch + 1)
        #expect(seqs(queue.takeAll()) == Array((1 + DesktopPacketQueue.overflowBatch)...17))
    }

    @Test func overflowPrefersFramesOlderThanTheNewestAnchor() {
        let queue = DesktopPacketQueue()
        for seq in 1...8 { _ = queue.enqueue(entry(seq, .video)) }
        _ = queue.enqueue(entry(9, .video, anchors: true))  // keyframe re-anchors ancestry
        for seq in 10...16 { _ = queue.enqueue(entry(seq, .video)) }
        #expect(queue.enqueue(entry(17, .video)))
        // Everything before the keyframe is obsolete; it and its deltas stay.
        #expect(queue.overflowDropCount == 8)
        #expect(seqs(queue.takeAll()) == Array(9...17))
    }

    @Test func jpegTilesKeepOnlyTheNewestWithoutCountingOverflow() {
        let queue = DesktopPacketQueue()
        for seq in 1...5 { #expect(queue.enqueue(entry(seq, .standalone))) }
        #expect(queue.pendingCount == 1)
        #expect(queue.overflowDropCount == 0)
        #expect(seqs(queue.takeAll()) == [5])
    }

    @Test func finishRejectsNewPacketsButKeepsQueuedOnesDrainable() {
        let queue = DesktopPacketQueue()
        _ = queue.enqueue(entry(1, .video))
        _ = queue.enqueue(entry(2, .standalone))
        queue.finish()
        #expect(queue.isFinished)
        #expect(!queue.enqueue(entry(3, .video)))
        // Standalone slot first (newest complete state), then the video FIFO.
        #expect(seqs(queue.takeAll()) == [2, 1])
    }

    @Test func probeClassifiesWireHeadersWithoutDecodingPayloads() throws {
        let key = DesktopPacketQueue.probe(try videoWire(seq: 1, key: true), generation: 7)
        #expect(key.kind == .video && key.anchors && key.job.generation == 7)
        let delta = DesktopPacketQueue.probe(try videoWire(seq: 2, key: false), generation: 7)
        #expect(delta.kind == .video && !delta.anchors)
        let refresh = DesktopPacketQueue.probe(try videoWire(type: "hevc", seq: 3, key: false, recovery: true), generation: 7)
        #expect(refresh.kind == .video && refresh.anchors)
        #expect(DesktopPacketQueue.probe(try jpegWire(seq: 4), generation: 7).kind == .standalone)
        #expect(DesktopPacketQueue.probe(Data([0xff, 0xff, 0xff, 0xff]), generation: 1).kind == .standalone)
    }

    /// The bug being fixed: a 16-frame 60 fps burst reached the decoder as one
    /// frame plus a 15-frame gap, which the receive stats reported as loss and
    /// `DesktopH264Continuity` turned into a recovery request. The FIFO hands
    /// every frame to the actor in order: received 16, lost 0.
    @Test func workerFeedsASixteenPacketVideoBurstToTheDecoderInOrder() async throws {
        let worker = DesktopFrameWorker()
        _ = await worker.configure(generation: 1, display: "display-1", newStream: true)
        await worker.acknowledge("display-1", generation: 1)
        for seq: UInt64 in 1...16 {
            #expect(worker.submit(try videoWire(seq: seq, key: seq == 1), generation: 1))
        }
        #expect(worker.pendingPacketCount == DesktopPacketQueue.videoCapacity)
        #expect(worker.overflowDropCount == 0)
        worker.finish()
        var published = 0
        await worker.run { _ in published += 1 }
        #expect(published == DesktopPacketQueue.videoCapacity)
        let window = worker.takeStatsWindow(rttMs: 0)
        #expect(window.receivedFrames == 16)
        #expect(window.lostFrames == 0)
        #expect(window.ackedSeq == 16)
    }
}
