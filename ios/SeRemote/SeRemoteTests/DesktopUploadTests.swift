import Foundation
import Testing
@testable import SeRemote

/// Implements the host side of `/remote/desktop/files` with scripted faults.
private actor FakeFileHost {
    enum Fault {
        /// The request never reached the host.
        case dropped
        /// The host handled it, but the answer was lost.
        case answerLost
        /// Only the first bytes of a chunk arrived.
        case truncated(Int)
        case reply(Int, String?)
        /// The host restarted and forgot its unfinished uploads.
        case restarted
    }

    private(set) var stored = Data()
    private(set) var saved: Data?
    private(set) var created = 0
    private(set) var deleted = 0
    private(set) var requests: [DesktopFileRequest] = []
    private var current: String?
    private var finished: String?
    private var faults: [Int: Fault]
    private var offline = false

    init(faults: [Int: Fault] = [:]) { self.faults = faults }

    func setOffline(_ value: Bool) { offline = value }

    func handle(_ request: DesktopFileRequest) throws -> DesktopFileResponse {
        requests.append(request)
        if offline { throw URLError(.notConnectedToInternet) }
        switch faults.removeValue(forKey: requests.count) {
        case .dropped: throw URLError(.networkConnectionLost)
        case .answerLost:
            _ = apply(request)
            throw URLError(.timedOut)
        case .truncated(let count):
            stored.append(request.body?.prefix(count) ?? Data())
            return Self.reply(400, ["code": "UPLOAD_INTERRUPTED"])
        case .reply(let status, let code):
            return Self.reply(status, code.map { ["code": $0] } ?? [:])
        case .restarted:
            current = nil
            finished = nil
            return apply(request)
        case nil: return apply(request)
        }
    }

    private func apply(_ request: DesktopFileRequest) -> DesktopFileResponse {
        if request.method == "POST", request.path == DesktopFileRequest.root {
            created += 1
            current = "upload-\(created)"
            stored = Data()
            return Self.reply(200, ["uploadId": current!, "offset": 0, "chunkBytes": 4 << 20])
        }
        if let finished, request.path == "\(DesktopFileRequest.root)/\(finished)/complete" {
            return Self.reply(200, ["fileName": "saved.bin"])
        }
        guard let current, request.path.hasPrefix("\(DesktopFileRequest.root)/\(current)") else {
            return Self.reply(404, ["code": "UPLOAD_NOT_FOUND"])
        }
        switch request.method {
        case "GET":
            return Self.reply(200, ["offset": stored.count])
        case "PUT":
            guard request.query["offset"] == String(stored.count) else {
                return Self.reply(409, ["code": "OFFSET_MISMATCH", "offset": stored.count])
            }
            stored.append(request.body ?? Data())
            return Self.reply(200, ["offset": stored.count])
        case "DELETE":
            deleted += 1
            self.current = nil
            return Self.reply(200, [:])
        default:
            saved = stored
            finished = current
            self.current = nil
            return Self.reply(200, ["fileName": "saved.bin"])
        }
    }

    private static func reply(_ status: Int, _ object: [String: Any]) -> DesktopFileResponse {
        DesktopFileResponse(status: status, body: (try? JSONSerialization.data(withJSONObject: object)) ?? Data())
    }
}

@MainActor
struct DesktopUploadTests {
    private static let chunk = DesktopUploadTransfer.chunkLimit

    private func makeSource(bytes: Int) throws -> (DesktopUploadSource, Data) {
        let data = Data((0 ..< bytes).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ $0 >> 8) })
        let url = try DesktopUploadSource.temporaryURL(name: "报告 1.bin")
        try data.write(to: url)
        return (try DesktopUploadSource(url: url, temporary: true), data)
    }

    private func transfer(_ source: DesktopUploadSource, _ host: FakeFileHost) -> DesktopUploadTransfer {
        DesktopUploadTransfer(source: source, exchange: { try await host.handle($0) }, pause: { _ in })
    }

    private func failure(_ transfer: DesktopUploadTransfer) async -> DesktopUploadError? {
        do {
            _ = try await transfer.run { _ in }
            return nil
        } catch {
            return error as? DesktopUploadError
        }
    }

    @Test func everyKindOfInterruptionStillSavesTheExactBytes() async throws {
        // Odd requests fail; each even one asks the host where to continue.
        let host = FakeFileHost(faults: [
            1: .dropped, 3: .answerLost, 5: .truncated(1_000), 7: .dropped, 9: .reply(502, nil)
        ])
        let (source, data) = try makeSource(bytes: Self.chunk * 3 + 17)
        defer { source.release() }
        var progress: [Int64] = []
        let name = try await transfer(source, host).run { progress.append($0) }
        #expect(name == "saved.bin")
        #expect(await host.saved == data)
        #expect(await host.created == 1)
        #expect(progress == progress.sorted(), "progress never runs backwards")
        #expect(progress.last == source.size)
        #expect(await host.requests.allSatisfy { ($0.body?.count ?? 0) <= Self.chunk })
    }

    @Test func anEmptyFileIsCompletedWithoutChunks() async throws {
        let host = FakeFileHost()
        let (source, _) = try makeSource(bytes: 0)
        defer { source.release() }
        _ = try await transfer(source, host).run { _ in }
        #expect(await host.saved == Data())
        #expect(await host.requests.map(\.method) == ["POST", "POST"])
    }

    @Test func aRetryAfterALongOutageContinuesTheSameUpload() async throws {
        let host = FakeFileHost()
        let (source, data) = try makeSource(bytes: Self.chunk * 2)
        defer { source.release() }
        let transfer = DesktopUploadTransfer(source: source, exchange: { request in
            let response = try await host.handle(request)
            if request.query["offset"] == "0" { await host.setOffline(true) }
            return response
        }, pause: { _ in })
        #expect(await failure(transfer) == .connection)
        #expect(await host.requests.count == 2 + DesktopUploadTransfer.maxStalls + 1)

        await host.setOffline(false)
        _ = try await transfer.run { _ in }
        #expect(await host.saved == data)
        #expect(await host.created == 1)
    }

    @Test func aRestartedHostReceivesTheWholeFileAgain() async throws {
        let host = FakeFileHost(faults: [3: .restarted])
        let (source, data) = try makeSource(bytes: Self.chunk * 2)
        defer { source.release() }
        _ = try await transfer(source, host).run { _ in }
        #expect(await host.saved == data)
        #expect(await host.created == 2)
    }

    @Test func aLostCompletionAnswerIsConfirmedByAskingAgain() async throws {
        let host = FakeFileHost(faults: [3: .answerLost])
        let (source, data) = try makeSource(bytes: 10)
        defer { source.release() }
        #expect(try await transfer(source, host).run { _ in } == "saved.bin")
        #expect(await host.saved == data)
        #expect(await host.created == 1, "the file must not be saved twice")
    }

    @Test func aCompletionTheHostForgotIsReportedAsUnconfirmed() async throws {
        let host = FakeFileHost(faults: [3: .answerLost, 4: .restarted])
        let (source, data) = try makeSource(bytes: 10)
        defer { source.release() }
        #expect(await failure(transfer(source, host)) == .unconfirmed)
        #expect(await host.saved == data)
    }

    @Test func refusalsStopImmediatelyWithTheirReason() async throws {
        let expected: [(FakeFileHost.Fault, DesktopUploadError)] = [
            (.reply(404, nil), .hostOutdated), (.reply(405, nil), .hostOutdated),
            (.reply(403, "CONTROL_DISABLED"), .controlDisabled), (.reply(413, "PAYLOAD_TOO_LARGE"), .tooLarge),
            (.reply(429, "TOO_MANY_UPLOADS"), .tooMany), (.reply(507, "DISK_FULL"), .diskFull),
            (.reply(403, "DOWNLOADS_DENIED"), .downloadsDenied)
        ]
        for (fault, error) in expected {
            let host = FakeFileHost(faults: [1: fault])
            let (source, _) = try makeSource(bytes: 10)
            defer { source.release() }
            #expect(await failure(transfer(source, host)) == error)
            #expect(await host.requests.count == 1)
        }
    }

    @Test func aFileThatShrinksIsReportedAsUnreadable() async throws {
        let host = FakeFileHost()
        let (source, _) = try makeSource(bytes: 100)
        defer { source.release() }
        try Data([1]).write(to: source.url)
        #expect(await failure(transfer(source, host)) == .unreadable)
        #expect(await host.saved == nil)
    }

    @Test func theQueueSendsInOrderAndCancellingDropsThePartialFile() async throws {
        let host = FakeFileHost()
        let gate = AsyncStream<Void>.makeStream()
        let queue = DesktopUploadQueue { request in
            if request.method == "PUT", await host.created == 1 {
                for await _ in gate.stream {}
                try Task.checkCancellation()
            }
            return try await host.handle(request)
        }
        let (first, _) = try makeSource(bytes: 50)
        let (second, data) = try makeSource(bytes: 60)
        queue.add(first)
        queue.add(second)
        #expect(queue.items.map(\.state) == [.sending, .waiting])
        while await host.created == 0 { await Task.yield() }

        queue.remove(queue.items[0].id)
        while queue.isActive { try await Task.sleep(for: .milliseconds(5)) }
        #expect(queue.items.map(\.state) == [.done])
        #expect(await host.saved == data)
        #expect(!FileManager.default.fileExists(atPath: first.url.path))
        #expect(!FileManager.default.fileExists(atPath: second.url.path))
        #expect(queue.fraction == 1)
    }

    @Test func picksAreSentInTheOrderChosenAndAFailedOneStaysListed() async throws {
        let host = FakeFileHost()
        let queue = DesktopUploadQueue { try await host.handle($0) }
        let (slow, _) = try makeSource(bytes: 20)
        let (fast, _) = try makeSource(bytes: 30)
        queue.prepare(name: "a") { try await Task.sleep(for: .milliseconds(40)); return slow }
        queue.prepare(name: "b") { throw DesktopUploadError.unreadable }
        queue.prepare(name: "c") { fast }
        #expect(queue.preparing == 3)
        while queue.preparing > 0 || queue.isActive { try await Task.sleep(for: .milliseconds(5)) }
        #expect(queue.items.map(\.size).filter { $0 > 0 }.last == 30)
        #expect(queue.items.contains { $0.name == "b" && $0.state == .failed(.unreadable) })
        #expect(await host.created == 2)
    }

    @Test func leavingTheHostStopsEverythingAndLaterFilesStillWork() async throws {
        let host = FakeFileHost()
        await host.setOffline(true)
        let queue = DesktopUploadQueue { try await host.handle($0) }
        let (first, _) = try makeSource(bytes: 50)
        let (second, _) = try makeSource(bytes: 60)
        let (late, _) = try makeSource(bytes: 70)
        queue.add(first)
        queue.add(second)
        queue.prepare(name: "late") { try? await Task.sleep(for: .milliseconds(30)); return late }
        while await host.requests.isEmpty { await Task.yield() }
        queue.cancelAll()
        #expect(queue.items.isEmpty)
        let copies = [first, second, late].map(\.url.path)
        for _ in 0 ..< 200 where copies.contains(where: FileManager.default.fileExists) {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(!copies.contains(where: FileManager.default.fileExists))
        #expect(queue.items.isEmpty)

        await host.setOffline(false)
        let (next, data) = try makeSource(bytes: 80)
        queue.add(next)
        while queue.isActive { try await Task.sleep(for: .milliseconds(5)) }
        #expect(queue.items.map(\.state) == [.done])
        #expect(await host.saved == data)
    }
}
