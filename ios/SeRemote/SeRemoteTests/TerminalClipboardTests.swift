import Foundation
import Network
import Testing
import UIKit
@testable import SeRemote

@MainActor
private final class PhonePasteboard: DesktopPasteboard {
    private(set) var changeCount = 3
    private(set) var writes = 0
    private var text: String?

    var hasStrings: Bool { text != nil }
    var hasImages: Bool { false }
    var string: String? {
        get { text }
        set { text = newValue; writes += 1; changeCount += 1 }
    }
    var image: UIImage? {
        get { nil }
        set {}
    }
}

/// A host on loopback that speaks the terminal WebSocket protocol.
@MainActor
private final class LoopbackHost {
    private let listener: NWListener
    private var connections: [NWConnection] = []
    private(set) var follows: [Bool] = []
    var knowsClipboard = true

    init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredInterfaceType = .loopback
        parameters.defaultProtocolStack.applicationProtocols.insert(NWProtocolWebSocket.Options(), at: 0)
        listener = try NWListener(using: parameters, on: .any)
    }

    func start() async throws -> URL {
        listener.newConnectionHandler = { [weak self] connection in
            MainActor.assumeIsolated { self?.accept(connection) }
        }
        listener.start(queue: .main)
        try await eventually { (self.listener.port?.rawValue ?? 0) != 0 }
        let port = try #require(listener.port?.rawValue)
        return try #require(URL(string: "http://127.0.0.1:\(port)"))
    }

    func stop() {
        connections.forEach { $0.cancel() }
        listener.cancel()
    }

    func copy(_ text: String) {
        guard let connection = connections.last else { return }
        send(["type": "event", "payload": ["type": "clipboard_copied", "text": text]], on: connection)
    }

    private func accept(_ connection: NWConnection) {
        connections.append(connection)
        connection.start(queue: .main)
        receive(on: connection)
    }

    private func receive(on connection: NWConnection) {
        connection.receiveMessage { [weak self] data, _, _, error in
            MainActor.assumeIsolated {
                guard let self, let data, error == nil else { return }
                self.answer(data, on: connection)
                self.receive(on: connection)
            }
        }
    }

    private func answer(_ data: Data, on connection: NWConnection) {
        guard let request = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let id = request["id"] as? String else { return }
        guard request["type"] as? String == "follow_clipboard" else {
            send(["id": id, "success": true, "data": [String: Any]()], on: connection)
            return
        }
        guard knowsClipboard else {
            send(["id": id, "success": false, "code": "NOT_IMPLEMENTED", "error": "unknown terminal request"], on: connection)
            return
        }
        let enabled = (request["payload"] as? [String: Any])?["enabled"] as? Bool ?? false
        follows.append(enabled)
        send(["id": id, "success": true, "data": ["following": enabled]], on: connection)
    }

    private func send(_ object: [String: Any], on connection: NWConnection) {
        guard let data = try? JSONSerialization.data(withJSONObject: object) else { return }
        let context = NWConnection.ContentContext(
            identifier: "frame", metadata: [NWProtocolWebSocket.Metadata(opcode: .text)]
        )
        connection.send(content: data, contentContext: context, isComplete: true, completion: .idempotent)
    }
}

@MainActor
private func eventually(_ condition: () -> Bool) async throws {
    for _ in 0 ..< 500 where !condition() {
        try await Task.sleep(for: .milliseconds(10))
    }
    try #require(condition(), "timed out")
}

@Suite("Terminal copies reach the phone clipboard")
@MainActor
struct TerminalClipboardTests {
    private static let osc52 = "\u{1b}]52;c;\(Data("复制的内容".utf8).base64EncodedString())\u{07}"

    private func liveTerminal(_ id: String) -> LiveTerminal {
        LiveTerminal(
            id: id, claim: nil, lastSeq: 0, cols: 80, rows: 24,
            title: "zsh", cwd: "/repo", gitBranch: nil, owned: false
        )
    }

    /// A store whose terminal "A" paints into a real canvas.
    private func mounted(fitted: Bool = true) -> (TerminalStore, PhonePasteboard, PhoneTerminalView, TerminalScreen.Coordinator) {
        let pasteboard = PhonePasteboard()
        let store = TerminalStore(clipboard: TerminalClipboard(pasteboard: pasteboard))
        store.terminals = [liveTerminal("A")]
        let view = PhoneTerminalView(frame: .zero)
        let coordinator = TerminalScreen.Coordinator(
            onSend: { _ in }, onResize: { _, _ in }, onTextScaleChange: { _, _ in }
        )
        coordinator.attach(view)
        view.terminalDelegate = coordinator
        coordinator.onCopy = { store.receiveProgramCopy($0) }
        store.installFeed(for: "A") { data, reset in coordinator.receive(data, reset: reset, into: view) }
        if fitted { fit(view, coordinator) }
        return (store, pasteboard, view, coordinator)
    }

    private func fit(_ view: PhoneTerminalView, _ coordinator: TerminalScreen.Coordinator) {
        view.frame = CGRect(x: 0, y: 0, width: 390, height: 700)
        view.layoutSubviews()
        coordinator.flushFeedIfFitted(view)
    }

    @Test("A live OSC 52 copy lands on the phone")
    func programCopy() {
        let (store, pasteboard, view, _) = mounted()
        store.deliverOutput(terminalId: "A", data: Data(Self.osc52.utf8))
        #expect(pasteboard.string == "复制的内容")
        #expect(store.clipboard.copies == 1)
        withExtendedLifetime(view) {}
    }

    @Test("Opening a terminal does not repeat its old copies")
    func replayedCopy() {
        let (store, pasteboard, view, _) = mounted()
        store.deliverOutput(terminalId: "A", data: Data(Self.osc52.utf8), replay: true)
        #expect(pasteboard.writes == 0)
        store.deliverOutput(terminalId: "A", data: Data(Self.osc52.utf8))
        #expect(pasteboard.writes == 1, "output after the replay is live again")
        withExtendedLifetime(view) {}
    }

    @Test("Output held for the first layout does not touch the clipboard")
    func heldCopy() {
        let (store, pasteboard, view, coordinator) = mounted(fitted: false)
        store.deliverOutput(terminalId: "A", data: Data(Self.osc52.utf8))
        fit(view, coordinator)
        #expect(coordinator.didApplyReplay)
        #expect(pasteboard.writes == 0)
    }

    @Test("One copy that arrives twice is written once")
    func duplicateCopy() {
        let pasteboard = PhonePasteboard()
        let clipboard = TerminalClipboard(pasteboard: pasteboard)
        clipboard.receive("same")
        clipboard.receive("same")
        clipboard.receive("")
        #expect(pasteboard.writes == 1)
        #expect(clipboard.copies == 1)

        pasteboard.string = "copied on the phone"
        clipboard.receive("same")
        #expect(pasteboard.string == "same", "copying it again must replace newer phone content")
        #expect(clipboard.copies == 2)
    }

    @Test("Replayed frames stay marked until they are painted")
    func replayFlag() {
        let live = TerminalSocket.outputFrame(from: ["type": "data", "terminalId": "A", "seq": 1, "data": [65]])
        #expect(live?.isReplay == false)
        let replay = TerminalSocket.outputFrame(from: [
            "type": "replay", "terminalId": "A", "chunks": [["seq": 1, "data": [65]]]
        ])
        #expect(replay?.isReplay == true)

        func binary(_ kind: UInt8) -> Data {
            Data("TML2".utf8) + Data([kind, 0, 1, 0, 0, 0, 0, 0, 0, 0, 7]) + Data("A!".utf8)
        }
        #expect(TerminalSocket.binaryOutputFrame(from: binary(1))?.isReplay == false)
        let held = TerminalSocket.binaryOutputFrame(from: binary(2))
        #expect(held?.isReplay == true)
        let released = TerminalSocket.framesAfterAttach([held].compactMap { $0 }, replyGap: true)
        #expect(released.frames.map(\.isReplay) == [true])
    }

    @Test("Mac copies arrive only while a terminal is on screen, also after a reconnect")
    func hostCopies() async throws {
        let host = try LoopbackHost()
        defer { host.stop() }
        let origin = try await host.start()
        let credentials = HostCredentials(accessURL: origin, bearer: "fixture")
        let pasteboard = PhonePasteboard()
        let store = TerminalStore(clipboard: TerminalClipboard(pasteboard: pasteboard))
        let socket = TerminalSocket()
        defer { socket.stop() }
        store.attach(socket: socket, origin: origin, credentials: credentials)

        store.followHostCopies(true)
        try await socket.connect(origin: origin, credentials: credentials)
        try await eventually { host.follows == [true] }
        try await Task.sleep(for: .milliseconds(100))
        host.copy("from pbcopy")
        try await eventually { pasteboard.string == "from pbcopy" }

        socket.stop()
        try await socket.connect(origin: origin, credentials: credentials)
        try await eventually { host.follows == [true, true] }
        try await Task.sleep(for: .milliseconds(100))
        host.copy("after reconnect")
        try await eventually { pasteboard.string == "after reconnect" }

        store.followHostCopies(false)
        try await eventually { host.follows == [true, true, false] }
        host.copy("terminal closed")
        try await Task.sleep(for: .milliseconds(300))
        #expect(pasteboard.string == "after reconnect")
    }

    @Test("A host without clipboard support keeps the terminal connected")
    func olderHost() async throws {
        let host = try LoopbackHost()
        host.knowsClipboard = false
        defer { host.stop() }
        let origin = try await host.start()
        let credentials = HostCredentials(accessURL: origin, bearer: "fixture")
        let pasteboard = PhonePasteboard()
        let store = TerminalStore(clipboard: TerminalClipboard(pasteboard: pasteboard))
        let socket = TerminalSocket()
        defer { socket.stop() }
        store.attach(socket: socket, origin: origin, credentials: credentials)
        try await socket.connect(origin: origin, credentials: credentials)
        store.followHostCopies(true)
        try await Task.sleep(for: .milliseconds(300))
        host.copy("unexpected")
        try await Task.sleep(for: .milliseconds(300))
        #expect(pasteboard.writes == 0)
        #expect(socket.isConnected)
        #expect(store.errorMessage == nil)
    }
}
