import Foundation
import Testing
@testable import SeRemote

/// Minimal host implementing `/remote/desktop/files`, letting each test script
/// the completion receipt per upload.
private actor ReceiptFileHost {
    typealias Complete = @Sendable (_ name: String, _ attempt: Int) -> (status: Int, body: Data)

    private(set) var requests: [DesktopFileRequest] = []
    private(set) var created = 0
    private(set) var saved: [(fileName: String, data: Data)] = []
    private var uploads: [String: (name: String, data: Data)] = [:]
    private var attempts: [String: Int] = [:]
    private let complete: Complete

    init(complete: @escaping Complete = { name, _ in
        ReceiptFileHost.reply(200, ["fileName": name])
    }) {
        self.complete = complete
    }

    nonisolated static func reply(_ status: Int, _ object: [String: Any]) -> (status: Int, body: Data) {
        (status, (try? JSONSerialization.data(withJSONObject: object)) ?? Data())
    }

    nonisolated static func raw(_ status: Int, _ text: String) -> (status: Int, body: Data) {
        (status, Data(text.utf8))
    }

    func handle(_ request: DesktopFileRequest) -> DesktopFileResponse {
        requests.append(request)
        if request.method == "POST", request.path == DesktopFileRequest.root {
            created += 1
            let id = "upload-\(created)"
            let object = (try? JSONSerialization.jsonObject(with: request.body ?? Data())) as? [String: Any]
            let name = object?["name"] as? String ?? "file"
            uploads[id] = (name, Data())
            return Self.response(Self.reply(200, ["uploadId": id, "offset": 0, "chunkBytes": 1 << 20]))
        }
        let parts = request.path.split(separator: "/").map(String.init)
        guard parts.count >= 4, parts[1] == "desktop", parts[2] == "files",
              let id = parts.dropFirst(3).first, var upload = uploads[id] else {
            return Self.response(Self.reply(404, ["code": "UPLOAD_NOT_FOUND"]))
        }
        if parts.count == 5, parts[4] == "complete" {
            let attempt = (attempts[id] ?? 0) + 1
            attempts[id] = attempt
            let answer = complete(upload.name, attempt)
            if (200 ..< 300).contains(answer.status),
               let object = (try? JSONSerialization.jsonObject(with: answer.body)) as? [String: Any],
               let fileName = object["fileName"] as? String {
                saved.append((fileName, upload.data))
            }
            return Self.response(answer)
        }
        switch request.method {
        case "GET":
            return Self.response(Self.reply(200, ["offset": upload.data.count]))
        case "PUT":
            upload.data.append(request.body ?? Data())
            uploads[id] = upload
            return Self.response(Self.reply(200, ["offset": upload.data.count]))
        case "DELETE":
            uploads[id] = nil
            return Self.response(Self.reply(200, [:]))
        default:
            return Self.response(Self.reply(404, ["code": "UPLOAD_NOT_FOUND"]))
        }
    }

    private nonisolated static func response(_ reply: (status: Int, body: Data)) -> DesktopFileResponse {
        DesktopFileResponse(status: reply.status, body: reply.body)
    }
}

/// Thread-safe counter for scripted host answers.
private nonisolated final class ReceiptCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var value = 0

    func next() -> Int {
        lock.lock()
        defer { lock.unlock() }
        value += 1
        return value
    }
}

@MainActor
struct DesktopUploadResultTests {
    private func makeSource(name: String, bytes: Int = 8) throws -> DesktopUploadSource {
        let url = try DesktopUploadSource.temporaryURL(name: name)
        try Data(repeating: 0x5A, count: bytes).write(to: url)
        return try DesktopUploadSource(url: url, temporary: true)
    }

    private func makeURL(name: String, bytes: Int = 8) throws -> URL {
        let url = try DesktopUploadSource.temporaryURL(name: name)
        try Data(repeating: 0x5A, count: bytes).write(to: url)
        return url
    }

    private func waitUntil(_ timeout: Int = 600, _ condition: () -> Bool) async -> Bool {
        for _ in 0 ..< timeout {
            if condition() { return true }
            try? await Task.sleep(for: .milliseconds(2))
        }
        return condition()
    }

    @Test func receiptPathIsSanitizedAndCompleteAsksForIt() async throws {
        let host = ReceiptFileHost { _, _ in
            ReceiptFileHost.reply(200, [
                "fileName": "a\nb\u{0}.txt",
                "filePath": "/Users/me/Downloads/a\u{2028}b\u{0}.txt",
            ])
        }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.add(try makeSource(name: "dirty.txt"))
        #expect(await waitUntil { queue.completion?.serial == 1 && !queue.isActive })
        let item = try #require(queue.items.first)
        #expect(item.state == .done)
        #expect(item.receipt?.fileName == "ab.txt")
        #expect(item.receipt?.filePath == "/Users/me/Downloads/ab.txt")
        #expect(item.path == "/Users/me/Downloads/ab.txt")
        #expect(queue.successPathsText == "/Users/me/Downloads/ab.txt")
        #expect(!queue.successPathsText.contains("\n"))
        #expect(queue.successPathsText.unicodeScalars.allSatisfy { $0.value != 0 && $0.value != 0x2028 })
        let completes = await host.requests.filter { $0.path.hasSuffix("/complete") }
        #expect(completes.count == 1)
        #expect(completes.first?.query == ["includePath": "true"])
    }

    @Test func oldHostShowsDownloadsRelativePathWithoutInventingAnAbsoluteOne() async throws {
        let host = ReceiptFileHost { _, _ in
            ReceiptFileHost.reply(200, ["fileName": "报告 (1).bin"])
        }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.add(try makeSource(name: "报告.bin"))
        #expect(await waitUntil { queue.completion?.serial == 1 && !queue.isActive })
        let item = try #require(queue.items.first)
        #expect(item.state == .done)
        #expect(item.receipt?.filePath == nil)
        #expect(item.path == "Downloads/报告 (1).bin")
        #expect(!(item.path ?? "").hasPrefix("/"))
        #expect(queue.successPathsText == "Downloads/报告 (1).bin")
    }

    @Test func unusableHostPathFallsBackInsteadOfFakingAnAbsolutePath() async throws {
        let cases: [(String, String)] = [
            ("Downloads/x.txt", "Downloads/x.txt"),
            ("/Users/me/Downloads/y.txt", "Downloads/x.txt"),
            ("/Users/me/../x.txt", "Downloads/x.txt"),
            ("", "Downloads/x.txt"),
        ]
        for (reported, expected) in cases {
            let host = ReceiptFileHost { _, _ in
                ReceiptFileHost.reply(200, ["fileName": "x.txt", "filePath": reported])
            }
            let queue = DesktopUploadQueue { await host.handle($0) }
            queue.add(try makeSource(name: "x.txt"))
            #expect(await waitUntil { queue.completion != nil && !queue.isActive })
            let item = try #require(queue.items.first)
            #expect(item.state == .done)
            #expect(item.receipt?.filePath == nil)
            #expect(item.path == expected)
            queue.cancelAll()
        }
    }

    @Test func invalidReceiptIsNotSuccessAndCanBeRetried() async throws {
        let host = ReceiptFileHost { name, attempt in
            attempt == 1
                ? ReceiptFileHost.raw(200, "<html>gateway</html>")
                : ReceiptFileHost.reply(200, [
                    "fileName": name, "filePath": "/Users/me/Downloads/\(name)",
                ])
        }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.add(try makeSource(name: "note.txt"))
        #expect(await waitUntil { queue.completion?.serial == 1 && !queue.isActive })
        let failed = try #require(queue.items.first)
        #expect(failed.state == .failed(.rejected("INVALID_RESPONSE")))
        #expect(failed.receipt == nil)
        #expect(failed.path == nil)
        #expect(queue.successPaths.isEmpty)
        #expect(queue.hasFailure)
        #expect(queue.canRetry(failed))
        #expect(queue.takeCompletion())
        #expect(!queue.takeCompletion())

        queue.retry(failed.id)
        #expect(await waitUntil { queue.completion?.serial == 2 && !queue.isActive })
        let done = try #require(queue.items.first)
        #expect(done.state == .done)
        #expect(done.path == "/Users/me/Downloads/note.txt")
        #expect(queue.items.count == 1)
        #expect(queue.takeCompletion())
    }

    @Test func multipleFilesListDuplicateRenamesInOrderAndRetryPartialFailure() async throws {
        let counter = ReceiptCounter()
        let host = ReceiptFileHost { name, _ in
            let n = counter.next()
            switch (name, n) {
            case ("photo.jpg", 3):
                return ReceiptFileHost.raw(507, "{\"code\":\"DISK_FULL\"}")
            case ("report.txt", 1):
                return ReceiptFileHost.reply(200, [
                    "fileName": "report.txt", "filePath": "/Users/me/Downloads/report.txt",
                ])
            case ("report.txt", 2):
                return ReceiptFileHost.reply(200, [
                    "fileName": "report (1).txt", "filePath": "/Users/me/Downloads/report (1).txt",
                ])
            default:
                return ReceiptFileHost.reply(200, [
                    "fileName": name, "filePath": "/Users/me/Downloads/\(name)",
                ])
            }
        }
        let urls = [
            try makeURL(name: "report.txt"),
            try makeURL(name: "report.txt"),
            try makeURL(name: "photo.jpg"),
        ]
        defer { for url in urls { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) } }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.add(files: urls)
        #expect(await waitUntil { queue.completion?.serial == 1 && !queue.isActive })
        #expect(queue.items.map(\.state) == [.done, .done, .failed(.diskFull)])
        #expect(queue.items.map(\.receipt?.fileName) == ["report.txt", "report (1).txt", nil])
        #expect(queue.successPaths == [
            "/Users/me/Downloads/report.txt", "/Users/me/Downloads/report (1).txt",
        ])
        #expect(queue.successPathsText == "/Users/me/Downloads/report.txt\n/Users/me/Downloads/report (1).txt")
        #expect(queue.takeCompletion())
        let failedID = try #require(queue.items.last?.id)
        #expect(queue.canRetry(queue.items[2]))

        queue.retry(failedID)
        #expect(await waitUntil { queue.completion?.serial == 2 && !queue.isActive })
        #expect(queue.items.map(\.state) == [.done, .done, .done])
        #expect(queue.items.map(\.receipt?.fileName) == ["report.txt", "report (1).txt", "photo.jpg"])
        #expect(queue.successPathsText == [
            "/Users/me/Downloads/report.txt",
            "/Users/me/Downloads/report (1).txt",
            "/Users/me/Downloads/photo.jpg",
        ].joined(separator: "\n"))
        #expect(queue.takeCompletion())
    }

    @Test func asynchronousPhotoPreparationKeepsEarlierResultsAndReportsOneBatch() async throws {
        let host = ReceiptFileHost { name, _ in
            ReceiptFileHost.reply(200, ["fileName": name, "filePath": "/Users/me/Downloads/\(name)"])
        }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.prepare(name: "a") { try self.makeSource(name: "a.bin") }
        queue.prepare(name: "b") {
            for _ in 0 ..< 600 where queue.items.first?.state != .done {
                try await Task.sleep(for: .milliseconds(2))
            }
            return try self.makeSource(name: "b.bin")
        }
        var serials: [Int] = []
        for _ in 0 ..< 800 {
            if let completion = queue.completion, serials.last != completion.serial {
                serials.append(completion.serial)
            }
            if queue.preparing == 0, !queue.isActive, queue.completion != nil { break }
            try await Task.sleep(for: .milliseconds(2))
        }
        #expect(queue.preparing == 0 && !queue.isActive)
        #expect(queue.items.map(\.name) == ["a.bin", "b.bin"])
        #expect(queue.items.map(\.state) == [.done, .done])
        #expect(queue.items.allSatisfy { $0.receipt != nil })
        #expect(serials == [1], "the batch settles and reports once")
        #expect(queue.takeCompletion())
        #expect(!queue.takeCompletion())
    }

    @Test func leavingTheHostDoesNotReportACancelledBatch() async throws {
        let host = ReceiptFileHost()
        let gate = AsyncStream<Void>.makeStream()
        let queue = DesktopUploadQueue { request in
            if request.method == "PUT" {
                for await _ in gate.stream { try Task.checkCancellation() }
            }
            return await host.handle(request)
        }
        queue.add(try makeSource(name: "big.bin"))
        #expect(await waitUntil { queue.items.first?.state == .sending })
        // The queue marks a row as sending before the transfer actor starts.
        // Wait for a real creation, while the first PUT is still held by the gate.
        for _ in 0..<200 {
            if await host.created == 1 { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        try #require(await host.created == 1)
        queue.cancelAll()
        #expect(queue.items.isEmpty)
        #expect(queue.completion == nil)
        #expect(!queue.takeCompletion())
        try await Task.sleep(for: .milliseconds(30))
        #expect(queue.completion == nil)
        #expect(!queue.takeCompletion())
        #expect(await host.created == 1)
        gate.continuation.finish()
    }

    @Test func aNewPickAfterResultsReplacesTheFinishedBatch() async throws {
        let host = ReceiptFileHost { name, _ in
            ReceiptFileHost.reply(200, ["fileName": name, "filePath": "/Users/me/Downloads/\(name)"])
        }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.add(try makeSource(name: "first.txt"))
        #expect(await waitUntil { queue.completion?.serial == 1 && !queue.isActive })
        #expect(queue.takeCompletion())
        #expect(queue.successPaths == ["/Users/me/Downloads/first.txt"])

        queue.add(try makeSource(name: "second.txt"))
        #expect(!queue.items.contains { $0.name == "first.txt" })
        #expect(await waitUntil { queue.completion?.serial == 2 && !queue.isActive })
        #expect(queue.items.map(\.name) == ["second.txt"])
        #expect(queue.successPaths == ["/Users/me/Downloads/second.txt"])
        #expect(queue.takeCompletion())
        #expect(!queue.takeCompletion())
    }

    @Test func unreadablePickIsListedAndNotCopiedWithSuccesses() async throws {
        let host = ReceiptFileHost { name, _ in
            ReceiptFileHost.reply(200, ["fileName": name])
        }
        let valid = try makeURL(name: "ok.txt")
        defer { try? FileManager.default.removeItem(at: valid.deletingLastPathComponent()) }
        let missing = try DesktopUploadSource.temporaryURL(name: "gone.txt")
        defer { try? FileManager.default.removeItem(at: missing.deletingLastPathComponent()) }
        let queue = DesktopUploadQueue { await host.handle($0) }
        queue.add(files: [valid, missing])
        #expect(await waitUntil { queue.completion?.serial == 1 && !queue.isActive })
        #expect(queue.items.map(\.state) == [.done, .failed(.unreadable)])
        #expect(queue.items.map(\.name) == ["ok.txt", "gone.txt"])
        #expect(queue.items[0].receipt?.filePath == nil)
        #expect(queue.items[0].path == "Downloads/ok.txt")
        #expect(queue.successPaths == ["Downloads/ok.txt"])
        #expect(queue.successPathsText == "Downloads/ok.txt")
        #expect(!queue.canRetry(queue.items[1]))
    }

    @Test func receiptValidationRejectsAnswersWithoutASavedFileName() {
        #expect(DesktopUploadReceipt.valid(fileName: "", filePath: nil) == nil)
        #expect(DesktopUploadReceipt.valid(fileName: "  ", filePath: nil) == nil)
        #expect(DesktopUploadReceipt.valid(fileName: ".", filePath: nil) == nil)
        #expect(DesktopUploadReceipt.valid(fileName: "..", filePath: nil) == nil)
        #expect(DesktopUploadReceipt.valid(fileName: "a/b", filePath: nil) == nil)
        #expect(DesktopUploadReceipt.valid(fileName: "\n\u{0}", filePath: nil) == nil)
        let receipt = DesktopUploadReceipt.valid(fileName: " x.txt ", filePath: nil)
        #expect(receipt?.fileName == " x.txt ")
        #expect(receipt?.path == "Downloads/ x.txt ")
    }
}
