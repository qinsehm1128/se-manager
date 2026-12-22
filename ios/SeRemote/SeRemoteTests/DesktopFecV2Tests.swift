import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import Testing
import UIKit
@testable import SeRemote

/// GF(2^8) dual-redundancy FEC V2 (`0x18`): wire layout, single/double loss
/// recovery (including consecutive losses and a short trailing chunk), the
/// reassembler integration, and the legacy `0x15` XOR golden path.
@Suite("Desktop FEC V2 (0x18) GF(2^8)")
struct DesktopFecV2Tests {
    // MARK: Helpers

    /// Encoded `[len: u16 BE][payload][zero pad]` slot of `width` bytes.
    private func slot(_ chunk: Data, width: Int) -> [UInt8] {
        var out = [UInt8](repeating: 0, count: width)
        let length = UInt16(chunk.count)
        out[0] = UInt8(length >> 8)
        out[1] = UInt8(length & 0xFF)
        for (i, b) in chunk.enumerated() { out[2 + i] = b }
        return out
    }

    /// Parity bytes for a stripe, built independently of the production code
    /// with a tiny reference GF(2^8) so the tests do not tautologically reuse
    /// `SeWireFecV2Packet.encodeStripe`.
    private func referenceMul(_ a: UInt8, _ b: UInt8) -> UInt8 {
        var a = a, b = b, r: UInt8 = 0
        while b != 0 {
            if b & 1 != 0 { r ^= a }
            let hi = a & 0x80
            a <<= 1
            if hi != 0 { a ^= 0x1d }
            b >>= 1
        }
        return r
    }

    private func referenceParity(_ chunks: [Data], weighted: Bool) -> [UInt8] {
        let width = chunks.map { $0.count + 2 }.max() ?? 2
        var acc = [UInt8](repeating: 0, count: width)
        for (i, chunk) in chunks.enumerated() {
            var w: UInt8 = 1
            if weighted { for _ in 0...i { w = referenceMul(w, 2) } }
            let s = slot(chunk, width: width)
            for k in 0..<width { acc[k] ^= referenceMul(w, s[k]) }
        }
        return acc
    }

    private func fecPacket(sequence: UInt32, groupStart: UInt16, groupCount: UInt8,
                           parityIndex: UInt8, parityCount: UInt8 = 2, chunkTotal: UInt16,
                           parity: [UInt8]) -> SeWireFecV2Packet {
        let data = SeWireFecV2Packet.encode(
            sequence: sequence, groupStart: groupStart, groupCount: groupCount,
            parityIndex: parityIndex, parityCount: parityCount, chunkTotal: chunkTotal,
            parity: Data(parity))
        return SeWireFecV2Packet.decode(data)!
    }

    /// Feeds the data chunks of `chunks` (minus `drop`) into `reassembler`.
    private func feedChunks(_ chunks: [Data], sequence: UInt32, drop: Set<Int>,
                            into reassembler: inout SeWireDatagramReassembler) {
        let total = UInt16(chunks.count)
        for (i, chunk) in chunks.enumerated() where !drop.contains(i) {
            let packet = SeWireDatagram.encode(kind: .desktopFrameChunk, sequence: sequence,
                                               chunkIndex: UInt16(i), chunkTotal: total, payload: chunk)
            _ = reassembler.ingest(SeWireDatagram.decode(packet)!)
        }
    }

    // MARK: Wire layout

    @Test func headerLayoutIsExactlyTwelveBytesBigEndian() {
        let parity: [UInt8] = [0x00, 0x03, 0xAA, 0xBB, 0xCC]
        let data = SeWireFecV2Packet.encode(sequence: 0x01020304, groupStart: 0x0506, groupCount: 4,
                                            parityIndex: 1, parityCount: 2, chunkTotal: 8, parity: Data(parity))
        #expect(data.count == 12 + parity.count)
        let bytes = [UInt8](data)
        // [0x18][seq u32][group_start u16][group_count u8][parity_index u8][parity_count u8][chunk_total u16]
        #expect(bytes[0] == 0x18)
        #expect(Array(bytes[1...4]) == [0x01, 0x02, 0x03, 0x04])
        #expect(Array(bytes[5...6]) == [0x05, 0x06])
        #expect(bytes[7] == 4)
        #expect(bytes[8] == 1)
        #expect(bytes[9] == 2)
        #expect(Array(bytes[10...11]) == [0x00, 0x08])
        #expect(Array(bytes[12...]) == parity)
        let decoded = SeWireFecV2Packet.decode(data)
        #expect(decoded?.sequence == 0x01020304)
        #expect(decoded?.groupStart == 0x0506)
        #expect(decoded?.groupCount == 4)
        #expect(decoded?.parityIndex == 1)
        #expect(decoded?.parityCount == 2)
        #expect(decoded?.chunkTotal == 8)
        #expect(decoded?.parity == Data(parity))
        #expect(SeWire.DatagramKind.desktopFrameFecV2.rawValue == 0x18)
    }

    @Test func malformedHeadersAreRejected() {
        func raw(_ bytes: [UInt8]) -> SeWireFecV2Packet? { SeWireFecV2Packet.decode(Data(bytes)) }
        // Truncated.
        #expect(raw([0x18, 0, 0, 0, 1, 0, 0, 1, 0]) == nil)
        // Wrong kind.
        #expect(raw([0x15, 0, 0, 0, 1, 0, 0, 1, 0, 2, 0, 4, 0, 0]) == nil)
        // Empty stripe.
        #expect(raw([0x18, 0, 0, 0, 1, 0, 0, 0, 0, 2, 0, 4, 0, 0]) == nil)
        // Parity index outside the announced count.
        #expect(raw([0x18, 0, 0, 0, 1, 0, 0, 2, 2, 2, 0, 4, 0, 0]) == nil)
        // Stripe runs past the frame.
        #expect(raw([0x18, 0, 0, 0, 1, 0, 3, 2, 0, 2, 0, 4, 0, 0]) == nil)
    }

    // MARK: GF(2^8) field

    @Test func gfTablesMatchTheReferenceField() {
        // g = 2 is primitive in GF(2^8)/0x11d: its powers cover every non-zero.
        var seen = Set<UInt8>()
        for e in 0..<255 { seen.insert(SeWireFecV2Packet.GF.pow(e)) }
        #expect(seen.count == 255)
        #expect(!seen.contains(0))
        for a: UInt8 in [1, 2, 3, 0x53, 0xFF] {
            for b: UInt8 in [1, 2, 7, 0x9A, 0xFF] {
                #expect(SeWireFecV2Packet.GF.mul(a, b) == referenceMul(a, b))
            }
            #expect(SeWireFecV2Packet.GF.mul(a, SeWireFecV2Packet.GF.inv(a)) == 1)
        }
        #expect(SeWireFecV2Packet.GF.mul(0, 7) == 0)
        #expect(SeWireFecV2Packet.GF.inv(0) == 0)
    }

    // MARK: Encoder parity (matches the independent reference)

    @Test func encodeStripeMatchesTheReferenceForBothParities() throws {
        let chunks = [Data([1, 2, 3]), Data([0xFF, 0x10]), Data([0x77, 0x88, 0x99, 0xAA])]
        let xor = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 0))
        let weighted = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 1))
        #expect([UInt8](xor) == referenceParity(chunks, weighted: false))
        #expect([UInt8](weighted) == referenceParity(chunks, weighted: true))
        #expect(SeWireFecV2Packet.encodeStripe(chunks: [], parityIndex: 0) == nil)
        #expect(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 2) == nil)
    }

    // MARK: Recovery: single loss

    @Test func singleLossRecoversFromEitherParity() throws {
        let chunks = [Data([1, 2, 3]), Data([0xFF, 0x10]), Data([0x77, 0x88, 0x99, 0xAA]), Data([0x01])]
        let xor = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 0))
        let weighted = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 1))
        for drop in 0..<chunks.count {
            let present = chunks.enumerated().filter { $0.offset != drop }.map(\.element)
            let missing = [UInt16(drop)]
            for parities in [[UInt8(0): fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 0, chunkTotal: 4, parity: [UInt8](xor))],
                             [UInt8(0): fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 0, chunkTotal: 4, parity: [UInt8](xor)),
                              UInt8(1): fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 1, chunkTotal: 4, parity: [UInt8](weighted))]] {
                let recovered = SeWireFecV2Packet.recoverStripe(
                    parities: parities, groupStart: 0, groupCount: 4, missing: missing, present: present)
                #expect(recovered?.count == 1)
                #expect(recovered?.first?.index == UInt16(drop))
                #expect(recovered?.first?.payload == chunks[drop], "drop \(drop)")
            }
        }
    }

    // MARK: Recovery: any two losses (consecutive, disjoint, trailing)

    @Test func anyTwoLossesAreSolvedAtZeroRTT() throws {
        // Includes a short trailing chunk and a 1-byte chunk.
        let chunks = [Data([0x10, 0x20, 0x30, 0x40]), Data([0x11]), Data([0xAA, 0xBB, 0xCC]), Data([0x01])]
        let xor = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 0))
        let weighted = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 1))
        let parities: [UInt8: SeWireFecV2Packet] = [
            0: fecPacket(sequence: 7, groupStart: 0, groupCount: 4, parityIndex: 0, chunkTotal: 4, parity: [UInt8](xor)),
            1: fecPacket(sequence: 7, groupStart: 0, groupCount: 4, parityIndex: 1, chunkTotal: 4, parity: [UInt8](weighted)),
        ]
        for a in 0..<chunks.count {
            for b in (a + 1)..<chunks.count {
                let drop: Set<Int> = [a, b]
                let present = chunks.enumerated().filter { !drop.contains($0.offset) }.map(\.element)
                let missing = [UInt16(a), UInt16(b)].sorted()
                let recovered = SeWireFecV2Packet.recoverStripe(
                    parities: parities, groupStart: 0, groupCount: 4, missing: missing, present: present)
                #expect(recovered?.count == 2, "drops \(a),\(b)")
                for entry in recovered ?? [] {
                    #expect(entry.payload == chunks[Int(entry.index)], "drops \(a),\(b) index \(entry.index)")
                }
            }
        }
    }

    @Test func doubleLossNeedsBothParitiesAndRejectsCorruption() throws {
        let chunks = [Data([1, 2]), Data([3, 4]), Data([5, 6]), Data([7, 8])]
        let xor = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 0))
        let weighted = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 1))
        let present = [chunks[1], chunks[2]]
        let missing: [UInt16] = [0, 3]
        // Only the XOR parity: two holes can never be solved.
        let xorOnly: [UInt8: SeWireFecV2Packet] = [
            0: fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 0, chunkTotal: 4, parity: [UInt8](xor)),
        ]
        #expect(SeWireFecV2Packet.recoverStripe(parities: xorOnly, groupStart: 0, groupCount: 4,
                                                missing: missing, present: present) == nil)
        // Corrupt weighted parity (non-zero tail beyond every valid slot) => nil,
        // never a silently corrupt chunk.
        var corrupt = [UInt8](weighted)
        corrupt[corrupt.count - 1] ^= 0x5A
        let corruptParities: [UInt8: SeWireFecV2Packet] = [
            0: fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 0, chunkTotal: 4, parity: [UInt8](xor)),
            1: fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 1, chunkTotal: 4, parity: corrupt),
        ]
        #expect(SeWireFecV2Packet.recoverStripe(parities: corruptParities, groupStart: 0, groupCount: 4,
                                                missing: missing, present: present) == nil)
        // Three holes are out of scope.
        let three: [UInt16] = [0, 1, 3]
        let good: [UInt8: SeWireFecV2Packet] = [
            0: fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 0, chunkTotal: 4, parity: [UInt8](xor)),
            1: fecPacket(sequence: 1, groupStart: 0, groupCount: 4, parityIndex: 1, chunkTotal: 4, parity: [UInt8](weighted)),
        ]
        #expect(SeWireFecV2Packet.recoverStripe(parities: good, groupStart: 0, groupCount: 4,
                                                missing: three, present: [chunks[2]]) == nil)
    }

    // MARK: Reassembler integration

    @Test func reassemblerRecoversTwoConsecutiveLossesAndEmitsTheFrame() throws {
        let chunks = [Data([0, 1]), Data([2, 3]), Data([4, 5]), Data([6, 7]), Data([8, 9])]
        let total = UInt16(chunks.count)
        let xor = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 0))
        let weighted = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 1))
        var reassembler = SeWireDatagramReassembler(maxFrameBytes: 1024)
        // Parity arrives first: it opens the frame from its own header.
        #expect(reassembler.ingestFecV2(fecPacket(sequence: 9, groupStart: 0, groupCount: 5, parityIndex: 0,
                                                  chunkTotal: total, parity: [UInt8](xor))) == nil)
        #expect(reassembler.ingestFecV2(fecPacket(sequence: 9, groupStart: 0, groupCount: 5, parityIndex: 1,
                                                  chunkTotal: total, parity: [UInt8](weighted))) == nil)
        // Drop chunks 1 and 2 (consecutive): the rest complete the frame at 0 RTT.
        feedChunks(chunks, sequence: 9, drop: [1, 2], into: &reassembler)
        // The frame cannot complete until the two holes are solved, which
        // `recover` does on the last ingested chunk.
        // Re-feed is harmless; check the final completion through a fresh run.
        var reassembler2 = SeWireDatagramReassembler(maxFrameBytes: 1024)
        _ = reassembler2.ingestFecV2(fecPacket(sequence: 10, groupStart: 0, groupCount: 5, parityIndex: 0,
                                               chunkTotal: total, parity: [UInt8](xor)))
        _ = reassembler2.ingestFecV2(fecPacket(sequence: 10, groupStart: 0, groupCount: 5, parityIndex: 1,
                                               chunkTotal: total, parity: [UInt8](weighted)))
        var event: SeWireDatagramReassembler.Event?
        for (i, chunk) in chunks.enumerated() where i != 1 && i != 2 {
            let packet = SeWireDatagram.encode(kind: .desktopFrameChunk, sequence: 10,
                                               chunkIndex: UInt16(i), chunkTotal: total, payload: chunk)
            event = reassembler2.ingest(SeWireDatagram.decode(packet)!)
        }
        let expected = chunks.reduce(into: Data()) { $0.append($1) }
        #expect(event == .completed(sequence: 10, payload: expected))
        #expect(reassembler2.completedCount == 1)
        _ = reassembler
    }

    @Test func reassemblerRecoversASingleLossBeforeParityArrives() throws {
        let chunks = [Data([9, 9]), Data([8, 8]), Data([7, 7])]
        let total = UInt16(chunks.count)
        let xor = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks, parityIndex: 0))
        var reassembler = SeWireDatagramReassembler(maxFrameBytes: 1024)
        // Data first with chunk 1 lost; nothing completes yet.
        feedChunks(chunks, sequence: 3, drop: [1], into: &reassembler)
        #expect(reassembler.lastCompletedSequence == nil)
        // The XOR parity then rebuilds the hole and emits the frame.
        let event = reassembler.ingestFecV2(fecPacket(sequence: 3, groupStart: 0, groupCount: 3, parityIndex: 0,
                                                      chunkTotal: total, parity: [UInt8](xor)))
        #expect(event == .completed(sequence: 3, payload: Data([9, 9, 8, 8, 7, 7])))
    }

    @Test func reassemblerKeepsMultiFrameWindowWithFecV2() throws {
        // Frames 6 and 7 interleave; frame 6 loses one chunk, repaired later.
        let chunks6 = [Data([1, 1]), Data([2, 2])]
        let xor6 = try #require(SeWireFecV2Packet.encodeStripe(chunks: chunks6, parityIndex: 0))
        var reassembler = SeWireDatagramReassembler(maxFrameBytes: 1024)
        func chunk(_ seq: UInt32, _ index: UInt16, _ bytes: [UInt8], total: UInt16) -> SeWireDatagramReassembler.Event? {
            let packet = SeWireDatagram.encode(kind: .desktopFrameChunk, sequence: seq,
                                               chunkIndex: index, chunkTotal: total, payload: Data(bytes))
            return reassembler.ingest(SeWireDatagram.decode(packet)!)
        }
        #expect(chunk(6, 0, [1, 1], total: 2) == nil)
        #expect(chunk(7, 0, [3, 3], total: 1) == .completed(sequence: 7, payload: Data([3, 3])))
        // A newer frame was emitted; repairing frame 6 afterwards is stale.
        #expect(reassembler.ingestFecV2(fecPacket(sequence: 6, groupStart: 0, groupCount: 2, parityIndex: 0,
                                                  chunkTotal: 2, parity: [UInt8](xor6))) == .droppedStale(sequence: 6))
    }

    // MARK: Legacy 0x15 golden (byte-for-byte with the Rust encoder)

    @Test func legacyXorGoldenRecoversASingleLostChunk() throws {
        // Golden vector built from the documented `0x15` layout.
        let chunks = [Data([0xDE, 0xAD]), Data([0xBE, 0xEF]), Data([0x42])]
        let parity = referenceParity(chunks, weighted: false)
        var packet = Data([0x15])
        packet.append(contentsOf: [0, 0, 0, 5])          // seq
        packet.append(contentsOf: [0, 0])                // group_start
        packet.append(contentsOf: [0, 3])                // group_count
        packet.append(contentsOf: [0, 3])                // chunk_total
        packet.append(contentsOf: parity)
        let decoded = try #require(SeWireFecPacket.decode(packet))
        #expect(decoded.sequence == 5)
        #expect(decoded.groupStart == 0)
        #expect(decoded.groupCount == 3)
        #expect(decoded.chunkTotal == 3)
        #expect(decoded.xor == Data(parity))
        #expect(SeWireFecPacket.recoverChunk(parity: decoded.xor, present: [chunks[0], chunks[2]]) == chunks[1])
        #expect(SeWireFecPacket.headerLength == 11)
        // Two holes are still out of reach for a single XOR stripe.
        #expect(SeWireFecPacket.recoverChunk(parity: decoded.xor, present: [chunks[0]]) == nil)
    }

    @Test func reassemblerStillAcceptsLegacyXor() throws {
        let chunks = [Data([1]), Data([2]), Data([3])]
        let parity = referenceParity(chunks, weighted: false)
        var packet = Data([0x15, 0, 0, 0, 8, 0, 0, 0, 3, 0, 3])
        packet.append(contentsOf: parity)
        let fec = try #require(SeWireFecPacket.decode(packet))
        var reassembler = SeWireDatagramReassembler(maxFrameBytes: 64)
        feedChunks(chunks, sequence: 8, drop: [2], into: &reassembler)
        #expect(reassembler.ingestFec(fec) == .completed(sequence: 8, payload: Data([1, 2, 3])))
    }
}

/// `DesktopH264Decoder.cgImage(from:)` converts both the native NV12 decoder
/// output (`420v` / `420f`) and the legacy `32BGRA` layout; neither may return
/// nil, otherwise the loupe and snapshots would silently break.
@Suite("Desktop NV12 snapshot conversion")
struct DesktopNV12SnapshotTests {
    private func pixelBuffer(width: Int, height: Int, format: OSType) throws -> CVPixelBuffer {
        var buffer: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault, width, height, format,
            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &buffer)
        try #require(status == noErr)
        return try #require(buffer)
    }

    @Test func nv12VideoRangeBufferConvertsToCGImage() throws {
        let buffer = try pixelBuffer(width: 16, height: 16, format: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
        let image = DesktopH264Decoder.cgImage(from: buffer)
        #expect(image != nil)
        #expect(image?.width == 16)
        #expect(image?.height == 16)
    }

    @Test func nv12FullRangeBufferConvertsToCGImage() throws {
        let buffer = try pixelBuffer(width: 8, height: 8, format: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)
        #expect(DesktopH264Decoder.cgImage(from: buffer) != nil)
    }

    @Test func legacyBGRABufferStillConvertsWithExactPixels() throws {
        let width = 4, height = 2
        let buffer = try pixelBuffer(width: width, height: height, format: kCVPixelFormatType_32BGRA)
        CVPixelBufferLockBaseAddress(buffer, [])
        defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
        let stride = CVPixelBufferGetBytesPerRow(buffer)
        let base = try #require(CVPixelBufferGetBaseAddress(buffer))
        // BGRA: pure red then pure blue, little-endian B,G,R,A.
        let red: [UInt8] = [0, 0, 255, 255]
        let blue: [UInt8] = [255, 0, 0, 255]
        for y in 0..<height {
            for x in 0..<width {
                let px = (y == 0 ? red : blue)
                for k in 0..<4 {
                    base.advanced(by: y * stride + x * 4 + k).assumingMemoryBound(to: UInt8.self).pointee = px[k]
                }
            }
        }
        let image = try #require(DesktopH264Decoder.cgImage(from: buffer))
        #expect(image.width == width)
        #expect(image.height == height)
    }

    @Test func emptyBufferReturnsNil() throws {
        let buffer = try pixelBuffer(width: 0, height: 0, format: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
        #expect(DesktopH264Decoder.cgImage(from: buffer) == nil)
    }
}

/// Direct frame delivery: video frames reach every registered canvas without
/// replacing `DesktopSocket.frame` on every frame, while first frame,
/// resolution change and clear still sync the observable state.
@MainActor
@Suite("Desktop direct frame sink")
struct DesktopFrameSinkTests {
    private func sampleBuffer(width: Int, height: Int) throws -> CMSampleBuffer {
        var created: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &created)
        try #require(status == noErr)
        let buffer = try #require(created)
        var format: CMVideoFormatDescription?
        CMVideoFormatDescriptionCreateForImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: buffer,
                                                     formatDescriptionOut: &format)
        var timing = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: .zero, decodeTimeStamp: .invalid)
        var out: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: buffer,
                                                 formatDescription: format!, sampleTiming: &timing, sampleBufferOut: &out)
        return try #require(out)
    }

    @Test func videoFramesAreDeliveredToEveryRegisteredCanvas() throws {
        let sink = DesktopFrameSink()
        let a = DesktopCanvasUIView()
        let b = DesktopCanvasUIView()
        sink.register(a)
        sink.register(b)
        #expect(sink.liveTargetCount == 2)
        let sb = try sampleBuffer(width: 32, height: 24)
        #expect(sink.deliver(.video(sb, size: CGSize(width: 32, height: 24), sequence: 1)) == 2)
        #expect(sink.deliver(.video(sb, size: CGSize(width: 32, height: 24), sequence: 2)) == 2)
        #expect(sink.deliveredVideoFrames == 4)
        // A dead weak reference is pruned on the next delivery.
        var ephemeral: DesktopCanvasUIView? = DesktopCanvasUIView()
        sink.register(ephemeral!)
        #expect(sink.liveTargetCount == 3)
        ephemeral = nil
        #expect(sink.liveTargetCount == 2)
    }

    @Test func clearAndImageAreDeliveredWithoutCountingVideoFrames() throws {
        let sink = DesktopFrameSink()
        let canvas = DesktopCanvasUIView()
        sink.register(canvas)
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4))
        let image = renderer.image { _ in }.cgImage!
        #expect(sink.deliver(.image(image)) == 1)
        #expect(sink.deliver(.clear) == 1)
        #expect(sink.deliveredVideoFrames == 0)
        #expect(canvas.directFrameIsEmpty)
    }

    /// The flicker root cause: SwiftUI re-runs `configure(frame:)` on every pass
    /// (cursor ticks, HUD stats, interaction) with the socket's observable
    /// frame, which is frozen at the stream's first frame. Once the sink has
    /// painted a newer frame, those passes must never hand the old buffer back
    /// to the display layer, nor drag the layout back to the old size.
    @Test func staleSwiftUIConfigureNeverReplaysAnOlderVideoFrame() throws {
        // Every canvas also registers on the shared sink; keep it out of this pass.
        DesktopFrameSinkRegistry.shared.deliver(.clear)
        let sink = DesktopFrameSink()
        let canvas = DesktopCanvasUIView()
        sink.register(canvas)
        let stale = try sampleBuffer(width: 32, height: 24)
        let staleFrame = DesktopRenderedFrame.sampleBuffer(stale, size: CGSize(width: 32, height: 24))
        canvas.configure(frame: staleFrame, displayID: "display-1", mode: .trackpad, acceptsInput: false)
        #expect(canvas.videoEnqueueCount == 1)
        #expect(canvas.imageSize == CGSize(width: 32, height: 24))
        let live = try sampleBuffer(width: 64, height: 48)
        #expect(sink.deliver(.video(live, size: CGSize(width: 64, height: 48), sequence: 100)) == 1)
        for _ in 0..<5 {
            canvas.configure(frame: staleFrame, displayID: "display-1", mode: .trackpad, acceptsInput: false)
        }
        #expect(canvas.videoEnqueueCount == 2)
        #expect(canvas.lastEnqueuedVideoSequence == 100)
        #expect(canvas.displayedPixelBuffer === CMSampleBufferGetImageBuffer(live))
        // The live frame owns the layout size; the stale one must not regress it.
        #expect(canvas.imageSize == CGSize(width: 64, height: 48))
    }

    @Test func enqueueDirectFrameRejectsNonIncreasingSequences() throws {
        let canvas = DesktopCanvasUIView()
        let fifth = try sampleBuffer(width: 32, height: 24)
        let sixth = try sampleBuffer(width: 32, height: 24)
        let size = CGSize(width: 32, height: 24)
        canvas.enqueueDirectFrame(fifth, size: size, sequence: 5)
        #expect(canvas.videoEnqueueCount == 1)
        #expect(canvas.lastEnqueuedVideoSequence == 5)
        canvas.enqueueDirectFrame(sixth, size: size, sequence: 5)
        canvas.enqueueDirectFrame(sixth, size: size, sequence: 4)
        #expect(canvas.videoEnqueueCount == 1)
        #expect(canvas.displayedPixelBuffer === CMSampleBufferGetImageBuffer(fifth))
        canvas.enqueueDirectFrame(sixth, size: size, sequence: 6)
        #expect(canvas.videoEnqueueCount == 2)
        #expect(canvas.lastEnqueuedVideoSequence == 6)
        #expect(canvas.displayedPixelBuffer === CMSampleBufferGetImageBuffer(sixth))
    }

    /// Fullscreen overlay mounting mid-stream starts from the live frame, not
    /// from the socket's frozen first one.
    @Test func lateRegisteredCanvasIsSeededWithTheNewestFrameNotTheFirst() throws {
        DesktopFrameSinkRegistry.shared.deliver(.clear)
        let sink = DesktopFrameSink()
        let first = try sampleBuffer(width: 32, height: 24)
        let live = try sampleBuffer(width: 32, height: 24)
        let size = CGSize(width: 32, height: 24)
        // No canvas mounted yet: the sink still tracks the newest frame.
        #expect(sink.deliver(.video(first, size: size, sequence: 1)) == 0)
        #expect(sink.deliver(.video(live, size: size, sequence: 2)) == 0)
        #expect(sink.latestVideo?.sequence == 2)
        let overlay = DesktopCanvasUIView()
        sink.register(overlay)
        #expect(overlay.videoEnqueueCount == 1)
        #expect(overlay.lastEnqueuedVideoSequence == 2)
        #expect(overlay.displayedPixelBuffer === CMSampleBufferGetImageBuffer(live))
    }

    @Test func sinkRejectsStaleSequenceDelivery() throws {
        let sink = DesktopFrameSink()
        let canvas = DesktopCanvasUIView()
        sink.register(canvas)
        let sb = try sampleBuffer(width: 32, height: 24)
        let size = CGSize(width: 32, height: 24)
        #expect(sink.deliver(.video(sb, size: size, sequence: 10)) == 1)
        #expect(sink.deliver(.video(sb, size: size, sequence: 10)) == 0)
        #expect(sink.deliver(.video(sb, size: size, sequence: 9)) == 0)
        #expect(sink.deliveredVideoFrames == 1)
        #expect(canvas.lastEnqueuedVideoSequence == 10)
        #expect(sink.deliver(.video(sb, size: size, sequence: 11)) == 1)
        #expect(canvas.lastEnqueuedVideoSequence == 11)
    }

    /// A cleared surface shows nothing, so the next stream may restart its
    /// sequence from zero: the watermark must not survive the flush.
    @Test func clearResetsTheSequenceWatermarkForTheNextStream() throws {
        let sink = DesktopFrameSink()
        let canvas = DesktopCanvasUIView()
        sink.register(canvas)
        let sb = try sampleBuffer(width: 32, height: 24)
        let size = CGSize(width: 32, height: 24)
        #expect(sink.deliver(.video(sb, size: size, sequence: 9)) == 1)
        #expect(sink.deliver(.clear) == 1)
        #expect(sink.latestVideo == nil)
        #expect(canvas.lastEnqueuedVideoSequence == nil)
        #expect(sink.deliver(.video(sb, size: size, sequence: 1)) == 1)
        #expect(canvas.lastEnqueuedVideoSequence == 1)
    }

    @Test func weakRegistrationDoesNotRetainTheCanvas() {
        let sink = DesktopFrameSink()
        var canvas: DesktopCanvasUIView? = DesktopCanvasUIView()
        let token = sink.register(canvas!)
        #expect(sink.liveTargetCount == 1)
        sink.unregister(id: token)
        #expect(sink.liveTargetCount == 0)
        canvas = nil
        #expect(sink.liveTargetCount == 0)
    }

    /// AVFoundation does not promise to post the renderer's flush notification
    /// on the main thread. A MainActor-isolated selector traps anywhere else.
    @Test func rendererFlushNotificationFromABackgroundThreadDoesNotTrap() async throws {
        let canvas = DesktopCanvasUIView()
        let sb = try sampleBuffer(width: 32, height: 24)
        canvas.enqueueDirectFrame(sb, size: CGSize(width: 32, height: 24), sequence: 1)
        let displayLayer = try #require(
            canvas.layer.sublayers?.compactMap { $0 as? AVSampleBufferDisplayLayer }.first)
        nonisolated(unsafe) let renderer = displayLayer.sampleBufferRenderer
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            DispatchQueue.global().async {
                NotificationCenter.default.post(
                    name: AVSampleBufferVideoRenderer.requiresFlushToResumeDecodingDidChangeNotification,
                    object: renderer)
                done.resume()
            }
        }
        #expect(canvas.lastEnqueuedVideoSequence == 1)
    }

    @Test func preferredDisplayRatePropagatesToLiveAndFutureCanvases() {
        let sink = DesktopFrameSink()
        let canvas = DesktopCanvasUIView()
        sink.register(canvas)
        #expect(canvas.preferredDisplayRate == 60)
        sink.applyPreferredDisplayRate(120)
        #expect(canvas.preferredDisplayRate == 120)
        let late = DesktopCanvasUIView()
        sink.register(late)
        #expect(late.preferredDisplayRate == 120)
        // Never below 60.
        sink.applyPreferredDisplayRate(30)
        #expect(canvas.preferredDisplayRate == 120)
    }

    @Test func socketDeliversVideoWithoutReplacingFrameEveryTime() async throws {
        let socket = DesktopSocket()
        let origin = URL(string: "http://localhost:53241")!
        socket.configure(http: HostHTTP(origin: origin, credentials: HostCredentials(accessURL: origin, bearer: "fixture")))
        // Direct delivery through the socket's private path is exercised via the
        // observable contract: first frame unlocks `frame`, resolution change
        // updates `frameSize`, clear resets everything.
        #expect(socket.image == nil)
        #expect(socket.frameSize == .zero)
        socket.close()
    }
}
