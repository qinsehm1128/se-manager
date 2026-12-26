import CoreTransferable
import Foundation
import Observation
import UniformTypeIdentifiers

/// One request to `/remote/desktop/files` on the host.
nonisolated struct DesktopFileRequest: Equatable, Sendable {
    static let root = "/remote/desktop/files"

    let method: String
    var path = root
    var query: [String: String] = [:]
    var contentType: String?
    var body: Data?
}

nonisolated struct DesktopFileResponse: Equatable, Sendable {
    let status: Int
    let body: Data

    private var object: [String: Any]? {
        (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
    }

    /// Stable host code of a refused request; nil when a host without this
    /// route, a gateway or a tunnel answered instead.
    var code: String? { object?["code"] as? String }
    var offset: Int64? { (object?["offset"] as? NSNumber)?.int64Value }
}

nonisolated enum DesktopUploadError: Error, Equatable, Sendable {
    case hostOutdated
    case controlDisabled
    case notAllowed
    case tooLarge
    case tooMany
    case downloadsDenied
    case diskFull
    case unreadable
    case connection
    /// The host may have saved the file, but its answer never arrived.
    case unconfirmed
    case rejected(String)

    init(hostCode: String) {
        switch hostCode {
        case "CONTROL_DISABLED": self = .controlDisabled
        case "PAYLOAD_TOO_LARGE": self = .tooLarge
        case "TOO_MANY_UPLOADS": self = .tooMany
        case "DOWNLOADS_DENIED": self = .downloadsDenied
        case "DISK_FULL": self = .diskFull
        default: self = .rejected(hostCode)
        }
    }

    var logCode: String {
        switch self {
        case .hostOutdated: "HOST_OUTDATED"
        case .controlDisabled: "CONTROL_DISABLED"
        case .notAllowed: "FORBIDDEN"
        case .tooLarge: "PAYLOAD_TOO_LARGE"
        case .tooMany: "TOO_MANY_UPLOADS"
        case .downloadsDenied: "DOWNLOADS_DENIED"
        case .diskFull: "DISK_FULL"
        case .unreadable: "FILE_UNREADABLE"
        case .connection: "CONNECTION_LOST"
        case .unconfirmed: "UNCONFIRMED"
        case .rejected(let code): code
        }
    }

    var message: String {
        switch self {
        case .hostOutdated: String(localized: "Update Se Manager on the Mac to send files.", table: "DesktopControl")
        case .controlDisabled: String(localized: "Turn on remote control on the Mac first.", table: "DesktopControl")
        case .notAllowed: String(localized: "This device isn't allowed to send files.", table: "DesktopControl")
        case .tooLarge: String(localized: "Files over 2 GB can't be sent.", table: "DesktopControl")
        case .tooMany: String(localized: "Too many unfinished uploads.", table: "DesktopControl")
        case .downloadsDenied: String(localized: "Allow Se Manager to use Downloads on the Mac.", table: "DesktopControl")
        case .diskFull: String(localized: "The Mac is out of disk space.", table: "DesktopControl")
        case .unreadable: String(localized: "This file can't be read.", table: "DesktopControl")
        case .connection: String(localized: "Connection lost.", table: "DesktopControl")
        case .unconfirmed: String(localized: "Couldn't confirm. Check Downloads on the Mac.", table: "DesktopControl")
        case .rejected: String(localized: "The Mac couldn't save this file.", table: "DesktopControl")
        }
    }
}

/// A readable local file, held open for the sandbox until `release()`.
nonisolated struct DesktopUploadSource: Sendable {
    let url: URL
    let name: String
    let size: Int64
    private let scoped: Bool
    private let temporary: Bool

    /// `temporary` files belong to the upload and are deleted with it.
    init(url: URL, temporary: Bool = false) throws {
        let scoped = !temporary && url.startAccessingSecurityScopedResource()
        let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
        guard values?.isRegularFile == true, let size = values?.fileSize else {
            if scoped { url.stopAccessingSecurityScopedResource() }
            throw DesktopUploadError.unreadable
        }
        self.url = url
        self.name = url.lastPathComponent
        self.size = Int64(size)
        self.scoped = scoped
        self.temporary = temporary
    }

    func release() {
        if scoped { url.stopAccessingSecurityScopedResource() }
        if temporary { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
    }

    /// A private folder per file keeps the original name without collisions.
    static func temporaryURL(name: String) throws -> URL {
        let folder = FileManager.default.temporaryDirectory
            .appending(path: "DesktopUploads/\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder.appending(path: name, directoryHint: .notDirectory)
    }
}

/// A library photo or video copied to disk, so a long video never sits in memory.
nonisolated struct DesktopPickedMedia: Transferable {
    let url: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { try copy($0) }
        FileRepresentation(importedContentType: .image) { try copy($0) }
    }

    private static func copy(_ received: ReceivedTransferredFile) throws -> DesktopPickedMedia {
        let target = try DesktopUploadSource.temporaryURL(name: received.file.lastPathComponent)
        try FileManager.default.copyItem(at: received.file, to: target)
        return DesktopPickedMedia(url: target)
    }
}

/// Sends one file in order and always continues from the offset the host
/// reports, so a dropped connection never repeats or skips bytes.
actor DesktopUploadTransfer {
    typealias Exchange = @Sendable (DesktopFileRequest) async throws -> DesktopFileResponse
    typealias Pause = @Sendable (Duration) async throws -> Void

    /// Smaller than the host allows: the connection is shared with the picture
    /// and a slow cellular link must finish a chunk within its timeout.
    static let chunkLimit = 1 << 20
    /// Consecutive attempts without a new byte before the user has to retry.
    static let maxStalls = 8
    static let maxRestarts = 2

    private enum Step { case create, locate, send, complete }
    private enum Reply { case ok(Data), offset(Int64?), lost, interrupted }
    private nonisolated struct Create: Encodable { let name: String; let size: Int64 }
    private nonisolated struct Created: Decodable { let uploadId: String; let offset: Int64; let chunkBytes: Int }
    private nonisolated struct Position: Decodable { let offset: Int64 }
    private nonisolated struct Completed: Decodable { let fileName: String }

    private let source: DesktopUploadSource
    private let exchange: Exchange
    private let pause: Pause
    private var uploadID: String?
    private var offset: Int64 = 0
    private var chunkBytes = chunkLimit
    private var stalls = 0
    private var completionSent = false

    init(source: DesktopUploadSource, exchange: @escaping Exchange,
         pause: @escaping Pause = { try await Task.sleep(for: $0) }) {
        self.source = source
        self.exchange = exchange
        self.pause = pause
    }

    /// Returns the name the host saved the file under. After a thrown
    /// `.connection`, calling it again continues the same upload.
    func run(onProgress: @MainActor @Sendable (Int64) -> Void) async throws -> String {
        stalls = 0
        var restarts = 0
        var needsPosition = uploadID != nil
        while true {
            try Task.checkCancellation()
            let step: Step = uploadID == nil ? .create
                : needsPosition ? .locate
                : offset < source.size ? .send : .complete
            switch (step, try await send(request(for: step))) {
            case (.create, .ok(let body)):
                guard let created = try? JSONDecoder().decode(Created.self, from: body) else {
                    throw DesktopUploadError.hostOutdated
                }
                uploadID = created.uploadId
                offset = created.offset
                chunkBytes = max(1, min(Self.chunkLimit, created.chunkBytes))
            case (.locate, .ok(let body)), (.send, .ok(let body)):
                guard let position = try? JSONDecoder().decode(Position.self, from: body).offset,
                      (0 ... source.size).contains(position) else {
                    throw DesktopUploadError.rejected("INVALID_RESPONSE")
                }
                let advanced = position > offset
                offset = position
                needsPosition = false
                await onProgress(position)
                if advanced { stalls = 0 } else if step == .send { try await stall() }
            case (.complete, .ok(let body)):
                return (try? JSONDecoder().decode(Completed.self, from: body).fileName) ?? source.name
            case (_, .offset(let position)):
                if let position {
                    guard (0 ... source.size).contains(position) else {
                        throw DesktopUploadError.rejected("INVALID_RESPONSE")
                    }
                    offset = position
                }
                needsPosition = position == nil
                try await stall()
            case (_, .lost):
                let unconfirmed = completionSent
                uploadID = nil
                offset = 0
                needsPosition = false
                completionSent = false
                if unconfirmed { throw DesktopUploadError.unconfirmed }
                guard restarts < Self.maxRestarts else { throw DesktopUploadError.rejected("UPLOAD_NOT_FOUND") }
                restarts += 1
                await onProgress(0)
            case (_, .interrupted):
                if step == .complete { completionSent = true }
                needsPosition = step == .locate || step == .send
                try await stall()
            }
        }
    }

    /// Drops the unfinished part on the host. The host also expires it.
    func discard() async {
        guard let uploadID else { return }
        self.uploadID = nil
        do {
            let reply = try await exchange(DesktopFileRequest(
                method: "DELETE", path: "\(DesktopFileRequest.root)/\(uploadID)"))
            HostLog.session.info("desktop upload discarded status=\(reply.status, privacy: .public)")
        } catch {
            HostLog.session.info("desktop upload discard failed code=CONNECTION_LOST")
        }
    }

    private func stall() async throws {
        stalls += 1
        guard stalls <= Self.maxStalls else { throw DesktopUploadError.connection }
        try await pause(.seconds(1 << min(stalls - 1, 3)))
    }

    private func request(for step: Step) throws -> DesktopFileRequest {
        let path = uploadID.map { "\(DesktopFileRequest.root)/\($0)" } ?? DesktopFileRequest.root
        switch step {
        case .create:
            return DesktopFileRequest(
                method: "POST", contentType: "application/json",
                body: try JSONEncoder().encode(Create(name: source.name, size: source.size)))
        case .locate:
            return DesktopFileRequest(method: "GET", path: path)
        case .send:
            return DesktopFileRequest(
                method: "PUT", path: path, query: ["offset": String(offset)],
                contentType: "application/octet-stream", body: try readChunk())
        case .complete:
            return DesktopFileRequest(method: "POST", path: path + "/complete")
        }
    }

    private func readChunk() throws -> Data {
        let count = Int(min(Int64(chunkBytes), source.size - offset))
        do {
            let handle = try FileHandle(forReadingFrom: source.url)
            defer { try? handle.close() }
            try handle.seek(toOffset: UInt64(offset))
            if let data = try handle.read(upToCount: count), data.count == count { return data }
        } catch {
            HostLog.session.info("desktop upload read failed code=FILE_UNREADABLE")
        }
        throw DesktopUploadError.unreadable
    }

    private func send(_ request: DesktopFileRequest) async throws -> Reply {
        let response: DesktopFileResponse
        do {
            response = try await exchange(request)
        } catch let error as DesktopUploadError {
            throw error
        } catch {
            // A cancelled task also surfaces as a transport error.
            try Task.checkCancellation()
            return .interrupted
        }
        if (200 ..< 300).contains(response.status) { return .ok(response.body) }
        guard let code = response.code else {
            if response.status == 404 || response.status == 405 { throw DesktopUploadError.hostOutdated }
            if response.status == 413 { throw DesktopUploadError.tooLarge }
            return .interrupted
        }
        switch code {
        case "OFFSET_MISMATCH": return .offset(response.offset)
        case "UPLOAD_NOT_FOUND": return .lost
        case "UPLOAD_INTERRUPTED": return .interrupted
        default: throw DesktopUploadError(hostCode: code)
        }
    }
}

/// Files on their way to the Mac, one at a time. Owned by the session, so
/// leaving the remote page or rotating never stops an upload.
@MainActor
@Observable
final class DesktopUploadQueue {
    nonisolated enum State: Equatable, Sendable {
        case waiting, sending, done
        case failed(DesktopUploadError)
    }

    nonisolated struct Item: Identifiable, Equatable, Sendable {
        let id = UUID()
        let name: String
        let size: Int64
        var sent: Int64 = 0
        var state = State.waiting

        var fraction: Double {
            state == .done ? 1 : size > 0 ? min(1, Double(sent) / Double(size)) : 0
        }
    }

    private struct Entry {
        let source: DesktopUploadSource
        let transfer: DesktopUploadTransfer
    }

    private(set) var items: [Item] = []
    /// Picked items still being copied out of the photo library.
    private(set) var preparing = 0
    @ObservationIgnored private var preparation: Task<Void, Never>?
    /// Picks still loading when everything was cancelled belong to an older batch.
    @ObservationIgnored private var batch = 0
    @ObservationIgnored private var entries: [UUID: Entry] = [:]
    @ObservationIgnored private var running: (id: UUID, task: Task<Void, Never>)?
    @ObservationIgnored private let exchange: DesktopUploadTransfer.Exchange

    init(exchange: @escaping DesktopUploadTransfer.Exchange) {
        self.exchange = exchange
    }

    var isActive: Bool { items.contains { $0.state == .waiting || $0.state == .sending } }
    var hasFailure: Bool {
        items.contains { if case .failed = $0.state { true } else { false } }
    }

    /// Progress of everything listed, weighted by size.
    var fraction: Double {
        let total = items.reduce(0.0) { $0 + Double(max(1, $1.size)) }
        guard total > 0 else { return 0 }
        return items.reduce(0.0) { $0 + $1.fraction * Double(max(1, $1.size)) } / total
    }

    func add(_ source: DesktopUploadSource) {
        if !isActive { clearFinished() }
        let item = Item(name: source.name, size: source.size)
        entries[item.id] = Entry(source: source, transfer: DesktopUploadTransfer(source: source, exchange: exchange))
        items.append(item)
        startNext()
    }

    /// Loads one pick after another, in the order they were chosen.
    func prepare(name: String, _ load: @escaping @MainActor () async throws -> DesktopUploadSource) {
        preparing += 1
        let previous = preparation
        let batch = batch
        preparation = Task {
            await previous?.value
            defer { preparing -= 1 }
            guard batch == self.batch else { return }
            do {
                let source = try await load()
                if batch == self.batch { add(source) } else { source.release() }
            } catch {
                if batch == self.batch { addUnreadable(name: name) }
            }
        }
    }

    /// The user left this host: stop everything and free the files. The same
    /// session may start again later, so new files are still accepted.
    func cancelAll() {
        batch += 1
        preparation?.cancel()
        for item in items { remove(item.id) }
    }

    /// A pick that could not be opened still shows up, so it is never lost silently.
    func addUnreadable(name: String) {
        items.append(Item(name: name, size: 0, state: .failed(.unreadable)))
    }

    func canRetry(_ item: Item) -> Bool {
        guard case .failed = item.state else { return false }
        return entries[item.id] != nil
    }

    func retry(_ id: UUID) {
        guard let item = items.first(where: { $0.id == id }), canRetry(item) else { return }
        update(id) { $0.state = .waiting }
        startNext()
    }

    /// Cancels an unfinished file or removes a finished one from the list.
    func remove(_ id: UUID) {
        items.removeAll { $0.id == id }
        if running?.id == id {
            running?.task.cancel()
        } else {
            drop(id)
        }
    }

    func clearFinished() {
        items.removeAll { $0.state == .done }
    }

    private func startNext() {
        guard running == nil, let next = items.first(where: { $0.state == .waiting }),
              let entry = entries[next.id] else { return }
        let id = next.id
        update(id) { $0.state = .sending }
        HostLog.session.info("desktop upload started bytes=\(next.size, privacy: .public)")
        // Holds the queue until this file ends, so its copy is always released.
        running = (id, Task {
            var failure: DesktopUploadError?
            do {
                _ = try await entry.transfer.run { sent in
                    self.update(id) { $0.sent = sent }
                }
            } catch let error as DesktopUploadError {
                failure = error
            } catch {
                failure = .connection
            }
            finish(id, failure: failure)
        })
    }

    private func finish(_ id: UUID, failure: DesktopUploadError?) {
        running = nil
        HostLog.session.info("desktop upload ended code=\(failure?.logCode ?? "OK", privacy: .public)")
        if !items.contains(where: { $0.id == id }) {
            drop(id)
        } else if let failure {
            update(id) { $0.state = .failed(failure) }
        } else {
            update(id) { $0.state = .done }
            entries.removeValue(forKey: id)?.source.release()
        }
        startNext()
    }

    private func drop(_ id: UUID) {
        guard let entry = entries.removeValue(forKey: id) else { return }
        entry.source.release()
        Task { await entry.transfer.discard() }
    }

    private func update(_ id: UUID, _ change: (inout Item) -> Void) {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return }
        change(&items[index])
    }
}
