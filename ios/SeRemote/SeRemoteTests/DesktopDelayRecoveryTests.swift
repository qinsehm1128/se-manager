import Foundation
import Testing
@testable import SeRemote

/// Recovery of the delay estimate and of the loss counters around a stream
/// resume, replayed on the real estimator with the field timings.
///
/// Field report one: 3.8 s of stream, 529 s hidden, one old-baseline frame
/// (`ts = 532800`) at resume, then the rebuilt encoder's `ts = 0`. The window
/// kept the old frame as its minimum and reported a 532 s queue for ten
/// seconds with zero loss, which took the host from 5000 kbps / 60 fps to
/// 500 / 6.
///
/// Field report two: delay steady at 38 ms, host queue 2..6 ms, no wire loss,
/// frame rate down. The `seq > lastSeq + 1` gap rule turned every reorder or
/// repeat on the datagram path into a gap that never closed, so a stable link
/// reported heavy loss every window, and the host only ramps on `loss < 2%`.
@MainActor
@Suite("Remote desktop delay recovery")
struct DesktopDelayRecoveryTests {
    /// Phone uptime minus host `ts`: the clock offset the minimum must cancel.
    private let offset = 1_000_000.0

    private func feed(_ estimator: inout DesktopDelayEstimator, ts: UInt64, owd: Double = 50) {
        estimator.feed(ts: ts, owdMs: owd, arrivalMs: Double(ts) + owd)
    }

    // MARK: Delay estimator

    /// Sampled at every frame, stricter than the 500 ms report, with and
    /// without the resume reset the worker performs.
    @Test func oldBaselineFrameThenTimestampRestartReportsNoQueue() {
        for resumeReset in [false, true] {
            let box = DesktopDelayEstimatorBox()
            var maxQueue = 0
            var maxTrend = 0
            func note(_ now: Double) {
                guard let report = box.snapshot(nowMs: now) else { return }
                maxQueue = max(maxQueue, report.queueMs)
                maxTrend = max(maxTrend, abs(report.trendMs))
            }
            var ts: UInt64 = 0
            while ts <= 3_800 {
                box.record(ts: ts, arrivalMs: Double(ts) + offset + 50)
                ts += 16
            }
            note(offset + 3_900)
            // setVisible(false) / setVisible(true)
            if resumeReset { box.reset() }
            box.record(ts: 532_800, arrivalMs: 532_850 + offset)
            note(532_860 + offset)
            for frame in 0..<40 {
                let t = UInt64(frame) * 16
                box.record(ts: t, arrivalMs: 532_900 + offset + Double(t) + 50)
                note(532_900 + offset + Double(t) + 50)
            }
            #expect(maxQueue < 80, "resumeReset=\(resumeReset)")
            #expect(maxTrend < 80, "resumeReset=\(resumeReset)")
        }
    }

    /// The other mix order: the new baseline is live and a frame of the old
    /// one (large `ts`, collapsed `owd`) lands afterwards.
    @Test func stragglerOfTheOldBaselineAfterTheRestartIsDiscarded() {
        var estimator = DesktopDelayEstimator()
        feed(&estimator, ts: 100)
        feed(&estimator, ts: 116)
        estimator.feed(ts: 532_800, owdMs: 132 + 50 - 532_800, arrivalMs: 132 + 50)
        #expect(estimator.discarded == 1)
        #expect(estimator.samples.count == 2)
        #expect(estimator.held == nil)
        feed(&estimator, ts: 132)
        feed(&estimator, ts: 148)
        #expect(estimator.queueMs == 0)
        #expect(estimator.baselineTs == 148)
        #expect(estimator.samples.count == 4)
    }

    /// A frame arriving behind its successor (an FEC original after its
    /// repair) or twice: no new timing, never a restart.
    @Test func reorderedOrReplayedFrameIsDiscardedWithoutARestart() {
        var estimator = DesktopDelayEstimator()
        feed(&estimator, ts: 100)
        feed(&estimator, ts: 116)
        feed(&estimator, ts: 108)
        feed(&estimator, ts: 132)
        #expect(estimator.discarded == 1)
        #expect(estimator.samples.count == 3)
        #expect(estimator.held == nil)
        #expect(estimator.baselineTs == 132)
        #expect(estimator.queueMs == 0)

        var replay = DesktopDelayEstimator()
        feed(&replay, ts: 100)
        feed(&replay, ts: 100)
        feed(&replay, ts: 116)
        #expect(replay.discarded == 1)
        #expect(replay.samples.count == 2)
    }

    /// A stale frame of a younger stream regresses `ts` by seconds. It is
    /// held, and the stream continuing from the old `ts` refutes it; the
    /// window of the real stream is untouched.
    @Test func staleFrameBehindTheBaselineIsHeldThenRefuted() {
        var estimator = DesktopDelayEstimator()
        feed(&estimator, ts: 5_000)
        feed(&estimator, ts: 5_016)
        estimator.feed(ts: 1_500, owdMs: 5_032 + 50 - 1_500, arrivalMs: 5_032 + 50)
        #expect(estimator.held?.ts == 1_500)
        #expect(estimator.samples.count == 2)
        #expect(estimator.queueMs == 0)
        feed(&estimator, ts: 5_032)
        #expect(estimator.held == nil)
        #expect(estimator.discarded == 1)
        #expect(estimator.samples.count == 3)
        #expect(estimator.samples.first?.owdMs == 50)
        #expect(estimator.baselineTs == 5_032)
    }

    /// The host rebuilt its encoder: `ts` restarts and the next frame
    /// continues from the regressed value. The old window is dropped, both
    /// frames start the new baseline. Also the brief-pause replay (5.8 s).
    @Test func confirmedTimestampRestartDropsTheOldWindow() {
        var estimator = DesktopDelayEstimator()
        feed(&estimator, ts: 532_800)
        feed(&estimator, ts: 0)
        #expect(estimator.held?.ts == 0)
        #expect(estimator.samples.count == 1)
        #expect(estimator.queueMs == 0)
        feed(&estimator, ts: 16)
        #expect(estimator.held == nil)
        #expect(estimator.samples.map(\.owdMs) == [50, 50])
        #expect(estimator.baselineTs == 16)
        #expect(estimator.queueMs == 0)

        var brief = DesktopDelayEstimator()
        var ts: UInt64 = 0
        while ts <= 5_800 { feed(&brief, ts: ts); ts += 16 }
        feed(&brief, ts: 0)
        feed(&brief, ts: 16)
        #expect(brief.held == nil)
        #expect(brief.discarded == 0)
        #expect(brief.samples.count == 2)
        #expect(brief.queueMs == 0)
    }

    /// A weak link is congestion, not a restart: nothing is refused, the
    /// queue and the trend keep growing, the window keeps every sample.
    @Test func realCongestionIsStillMeasured() {
        var estimator = DesktopDelayEstimator()
        for frame in 0..<60 {
            estimator.feed(ts: UInt64(frame) * 16, owdMs: 50 + Double(frame) * 8,
                           arrivalMs: Double(frame) * 24 + 50)
        }
        #expect(estimator.discarded == 0)
        #expect(estimator.held == nil)
        #expect(estimator.samples.count == 60)
        #expect(estimator.queueMs > 200)
        #expect(estimator.trendMs > 0)
    }

    /// A queue that drains lowers the next minimum without a restart; only a
    /// collapse deeper than any queue the ABR let build is a straggler.
    @Test func drainedQueueLowersTheBaselineButAStragglerIsRefused() {
        var estimator = DesktopDelayEstimator()
        for frame in 0..<20 {
            estimator.feed(ts: UInt64(frame) * 16, owdMs: 500, arrivalMs: Double(frame) * 16 + 500)
        }
        for frame in 20..<40 {
            estimator.feed(ts: UInt64(frame) * 16, owdMs: 150, arrivalMs: Double(frame) * 16 + 150)
        }
        #expect(estimator.discarded == 0)
        #expect(estimator.samples.count == 40)
        #expect(estimator.queueMs == 0)
        estimator.feed(ts: 640, owdMs: 150 - 3_000, arrivalMs: 640 + 150)
        #expect(estimator.discarded == 1)
        #expect(estimator.samples.count == 40)
    }

    // MARK: Loss counters

    @Test func lateFrameClosesItsGapInsteadOfReportingLoss() {
        let stats = DesktopReceiveStatsBox()
        stats.recordArrival(seq: 10, atMs: 100)
        stats.recordArrival(seq: 12, atMs: 116)
        stats.recordArrival(seq: 11, atMs: 130)
        stats.recordArrival(seq: 13, atMs: 146)
        let window = stats.takeWindow(rttMs: 0, nowMs: 500)
        #expect(window.receivedFrames == 4)
        #expect(window.lostFrames == 0)
        #expect(window.lateFrames == 0)
        #expect(window.duplicateFrames == 0)
        #expect(window.ackedSeq == 13)
    }

    @Test func repeatIsNeitherLossNorReceive() {
        let stats = DesktopReceiveStatsBox()
        stats.recordArrival(seq: 10, atMs: 0)
        stats.recordArrival(seq: 11, atMs: 16)
        stats.recordArrival(seq: 11, atMs: 40)
        stats.recordArrival(seq: 12, atMs: 33)
        let window = stats.takeWindow(rttMs: 0, nowMs: 1_000)
        #expect(window.receivedFrames == 3)
        #expect(window.lostFrames == 0)
        #expect(window.duplicateFrames == 1)
    }

    /// Wire loss is still reported, exactly once; a frame arriving after its
    /// gap went out is late, not a second loss and not a free receive.
    @Test func realGapIsLostOnceAndALateArrivalDoesNotDiluteTheNextWindow() {
        let stats = DesktopReceiveStatsBox()
        stats.recordArrival(seq: 10, atMs: 0)
        stats.recordArrival(seq: 15, atMs: 100)
        let first = stats.takeWindow(rttMs: 0, nowMs: 1_000)
        #expect(first.lostFrames == 4)
        #expect(first.receivedFrames == 2)
        stats.recordArrival(seq: 12, atMs: 1_100)
        let second = stats.takeWindow(rttMs: 0, nowMs: 2_000)
        #expect(second.lostFrames == 0)
        #expect(second.receivedFrames == 0)
        #expect(second.lateFrames == 1)
    }

    /// A gap younger than the hold at report time may still close: it waits
    /// for the next window instead of going out as loss.
    @Test func gapYoungerThanTheConfirmHoldWaitsForTheNextWindow() {
        let stats = DesktopReceiveStatsBox()
        stats.recordArrival(seq: 10, atMs: 1_000)
        stats.recordArrival(seq: 12, atMs: 1_016)
        #expect(stats.takeWindow(rttMs: 0, nowMs: 1_200).lostFrames == 0)
        stats.recordArrival(seq: 11, atMs: 1_230)
        let window = stats.takeWindow(rttMs: 0, nowMs: 1_500)
        #expect(window.lostFrames == 0)
        #expect(window.receivedFrames == 1)

        let reported = DesktopReceiveStatsBox()
        reported.recordArrival(seq: 10, atMs: 0)
        reported.recordArrival(seq: 15, atMs: 100)
        #expect(reported.takeWindow(rttMs: 0, nowMs: 1_200).lostFrames == 4)
    }

    /// A new stream restarts `seq`; a straggler of the old one must not read
    /// as a gap of thousands, and the new stream counts from its first frame.
    @Test func streamRestartRebasesTheWindow() {
        let stats = DesktopReceiveStatsBox()
        stats.recordArrival(seq: 1, atMs: 0)
        stats.recordArrival(seq: 3, atMs: 16)
        stats.recordArrival(seq: 5, atMs: 32)
        _ = stats.takeWindow(rttMs: 0, nowMs: 500)
        stats.resetStream()
        stats.recordArrival(seq: 1, atMs: 100)
        stats.recordArrival(seq: 2, atMs: 116)
        let window = stats.takeWindow(rttMs: 0, nowMs: 1_000)
        #expect(window.receivedFrames == 2)
        #expect(window.lostFrames == 0)
        #expect(window.ackedSeq == 2)

        // Without the reset the jump itself re-bases; the following frames count normally.
        let jumped = DesktopReceiveStatsBox()
        jumped.recordArrival(seq: 10, atMs: 0)
        jumped.recordArrival(seq: 100_000, atMs: 100)
        let rebase = jumped.takeWindow(rttMs: 0, nowMs: 1_000)
        #expect(rebase.receivedFrames == 2)
        #expect(rebase.lostFrames == 0)
        #expect(rebase.ackedSeq == 100_000)
        jumped.recordArrival(seq: 100_001, atMs: 120)
        let next = jumped.takeWindow(rttMs: 0, nowMs: 1_000)
        #expect(next.receivedFrames == 1)
        #expect(next.lostFrames == 0)
    }

    /// Loss beyond the reorder tolerance is counted when the window passes
    /// it, never again at report time; positions below the stream's first
    /// `seq` never existed and are not losses.
    @Test func gapPastTheReorderWindowIsLostExactlyOnce() {
        let stats = DesktopReceiveStatsBox()
        for seq: UInt64 in 0...10 { stats.recordArrival(seq: seq, atMs: Double(seq) * 16) }
        stats.recordArrival(seq: 80, atMs: 200)
        let window = stats.takeWindow(rttMs: 0, nowMs: 1_000)
        #expect(window.lostFrames == 69)
        #expect(window.receivedFrames == 12)
        #expect(stats.takeWindow(rttMs: 0, nowMs: 2_000).lostFrames == 0)

        let startedAtOne = DesktopReceiveStatsBox()
        for seq: UInt64 in 1...100 { startedAtOne.recordArrival(seq: seq, atMs: Double(seq) * 16) }
        let clean = startedAtOne.takeWindow(rttMs: 0, nowMs: 2_000)
        #expect(clean.lostFrames == 0)
        #expect(clean.receivedFrames == 100)
    }

    /// One reorder per 20 frames at 60 fps (FEC repair before the original,
    /// relay reordering): every frame arrives, nothing is reported lost.
    @Test func reorderingAtSixtyFpsIsNeverReportedAsLoss() {
        let stats = DesktopReceiveStatsBox()
        var seq: UInt64 = 1
        var reportedLoss: UInt64 = 0
        for _ in 0..<10 {
            for frame in 0..<30 {
                if frame % 20 == 19 {
                    stats.recordArrival(seq: seq + 1, atMs: Double(seq + 1) * 16)
                } else if frame % 20 == 0, frame > 0 {
                    stats.recordArrival(seq: seq, atMs: Double(seq) * 16)
                    seq += 2
                } else {
                    stats.recordArrival(seq: seq, atMs: Double(seq) * 16)
                    seq += 1
                }
            }
            let window = stats.takeWindow(rttMs: 0, nowMs: Double(seq) * 16)
            #expect(window.receivedFrames == 30)
            reportedLoss += window.lostFrames
        }
        #expect(reportedLoss == 0)
    }

    // MARK: Frame worker

    /// Synthetic H.264 wire packet carrying a host `ts`; only the header
    /// matters for the estimator, the decode fails fast per packet.
    private func videoWire(seq: UInt64, ts: UInt64, key: Bool) throws -> Data {
        let sample: [UInt8] = key ? [0x65, 0x88] : [0x41, 0x9a]
        let parameterSets: [[UInt8]] = key ? [[0x67, 0x42], [0x68, 0xce]] : []
        let header: [String: Any] = ["type": "h264", "display": "display-1", "seq": seq, "w": 64, "h": 64,
                                     "key": key, "ps": parameterSets.map(\.count), "len": 4 + sample.count, "ts": ts]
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

    /// Hidden, the stream feeds nothing (old hosts keep sending past
    /// `set_visibility`); resume clears both baselines, so the first frame
    /// of the rebuilt encoder starts the estimate instead of landing on the
    /// old window.
    @Test func hiddenStreamFeedsNothingAndResumeClearsBothBaselines() async throws {
        let worker = DesktopFrameWorker()
        _ = await worker.configure(generation: 1, display: "display-1", newStream: true)
        await worker.acknowledge("display-1", generation: 1)
        worker.recordArrival(try videoWire(seq: 1, ts: 532_800, key: false), atMs: 532_850 + offset)
        #expect(worker.delayEstimator.snapshot() != nil)
        worker.setVisible(false)
        #expect(worker.delayEstimator.snapshot() == nil)
        worker.recordArrival(try videoWire(seq: 2, ts: 532_816, key: false), atMs: 532_866 + offset)
        #expect(worker.delayEstimator.snapshot() == nil)
        worker.setVisible(true)
        worker.recordArrival(try videoWire(seq: 3, ts: 0, key: true), atMs: 1_061_850 + offset)
        worker.recordArrival(try videoWire(seq: 4, ts: 16, key: false), atMs: 1_061_866 + offset)
        #expect(worker.delayEstimator.snapshot(nowMs: 1_061_900 + offset)?.queueMs == 0)
    }

    /// Before the meta is acknowledged the stream is not live: an early
    /// frame feeds nothing, the first one after it starts the baseline.
    @Test func framesBeforeTheStreamIsAcknowledgedFeedNothing() async throws {
        let worker = DesktopFrameWorker()
        _ = await worker.configure(generation: 1, display: "display-1", newStream: true)
        worker.recordArrival(try videoWire(seq: 1, ts: 5, key: false), atMs: 1_055)
        #expect(worker.delayEstimator.snapshot() == nil)
        await worker.acknowledge("display-1", generation: 1)
        worker.recordArrival(try videoWire(seq: 1, ts: 5, key: false), atMs: 1_055)
        #expect(worker.delayEstimator.snapshot() != nil)
    }

    /// Resume also re-bases the loss window: frames the host sent while the
    /// phone dropped them are not a gap, and the new keyframe counts.
    @Test func resumeRebasesTheLossWindow() async throws {
        let worker = DesktopFrameWorker()
        _ = await worker.configure(generation: 1, display: "display-1", newStream: true)
        await worker.acknowledge("display-1", generation: 1)
        let running = Task { await worker.run { _ in } }
        for seq: UInt64 in 1...3 {
            #expect(worker.submit(try videoWire(seq: seq, ts: seq * 16, key: seq == 1), generation: 1))
        }
        try await settle(worker)
        #expect(worker.takeStatsWindow(rttMs: 0).receivedFrames == 3)
        worker.setVisible(false)
        worker.setVisible(true)
        for seq: UInt64 in 1...2 {
            #expect(worker.submit(try videoWire(seq: seq, ts: seq * 16, key: seq == 1), generation: 1))
        }
        try await settle(worker)
        let window = worker.takeStatsWindow(rttMs: 0)
        #expect(window.receivedFrames == 2)
        #expect(window.lostFrames == 0)
        #expect(window.ackedSeq == 2)
        worker.finish()
        await running.value
    }

    /// Waits until the worker's queue is empty and its last frame is published.
    private func settle(_ worker: DesktopFrameWorker) async throws {
        while worker.pendingPacketCount > 0 { await Task.yield() }
        try await Task.sleep(for: .milliseconds(50))
    }
}
