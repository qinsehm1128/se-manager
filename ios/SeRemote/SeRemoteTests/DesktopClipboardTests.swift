import Testing
import UIKit
@testable import SeRemote

@MainActor
private final class FakePasteboard: DesktopPasteboard {
    private(set) var changeCount = 7
    private(set) var reads = 0
    private var text: String?
    private var picture: UIImage?

    var hasStrings: Bool { text != nil }
    var hasImages: Bool { picture != nil }
    var string: String? {
        get { reads += 1; return text }
        set { text = newValue; picture = nil; changeCount += 1 }
    }
    var image: UIImage? {
        get { reads += 1; return picture }
        set { picture = newValue; text = nil; changeCount += 1 }
    }
}

@MainActor
struct DesktopClipboardTests {
    private final class Sent {
        var frames: [[String: Any]] = []
        var texts: [String] { frames.filter { $0["type"] as? String == "clipboard_set" }.compactMap { $0["text"] as? String } }
    }

    private func session(controlling: Bool = true, syncs: Bool = true) -> (DesktopSocket, FakePasteboard, Sent) {
        let pasteboard = FakePasteboard()
        let sent = Sent()
        let socket = DesktopSocket()
        socket.clipboard = DesktopClipboardBridge(pasteboard: pasteboard)
        socket.syncsClipboard = { syncs }
        socket.onPreviewInput = { sent.frames.append($0) }
        socket.setPreviewVisible(true)
        socket.setPreviewInfo(DesktopInfo(supported: true, viewEnabled: true, controlEnabled: true,
            permissions: .init(screenRecording: true, accessibility: true), displays: [], codecs: ["jpeg"],
            streamFeatures: nil, desktopCapsVersion: 1, hostState: nil, wakeTarget: nil))
        socket.setPreviewState(.streaming)
        if controlling { socket.applyUserControlRequest(true, canEnableControl: true) }
        return (socket, pasteboard, sent)
    }

    @Test func aPhoneCopyIsSentOnceAndUnchanged() async {
        let (socket, pasteboard, sent) = session()
        defer { socket.close() }
        pasteboard.string = "旧内容"
        await socket.syncPhoneClipboard()
        #expect(sent.texts.isEmpty, "opening a session must not replace the Mac clipboard")
        #expect(pasteboard.reads == 0)

        pasteboard.string = "  缩进\n第二行\n"
        await socket.syncPhoneClipboard()
        await socket.syncPhoneClipboard()
        #expect(sent.texts == ["  缩进\n第二行\n"])
        #expect(pasteboard.reads == 1, "reading may prompt the user, so one copy is read once")
    }

    @Test func textFromTheMacLandsOnThePhoneAndIsNotSentBack() async throws {
        let (socket, pasteboard, sent) = session()
        defer { socket.close() }
        await socket.syncPhoneClipboard()
        try await socket.receivePreviewControl(["type": "clipboard_sync", "text": "来自电脑"])
        #expect(pasteboard.string == "来自电脑")
        await socket.syncPhoneClipboard()
        #expect(sent.texts.isEmpty)
    }

    @Test func theMacCanCopyTextThePhoneSentEarlier() async throws {
        let (socket, pasteboard, _) = session()
        defer { socket.close() }
        await socket.syncPhoneClipboard()
        pasteboard.string = "A"
        await socket.syncPhoneClipboard()
        try await socket.receivePreviewControl(["type": "clipboard_sync", "text": "B"])
        try await socket.receivePreviewControl(["type": "clipboard_sync", "text": "A"])
        #expect(pasteboard.string == "A")
    }

    @Test func pasteSendsTheClipboardBeforePressingCommandV() async {
        let (socket, pasteboard, sent) = session(syncs: false)
        defer { socket.close() }
        pasteboard.string = "粘贴内容"
        await socket.pastePhoneClipboard()
        await socket.pastePhoneClipboard()
        #expect(sent.frames.compactMap { $0["type"] as? String }
            == ["clipboard_set", "key", "key", "clipboard_set", "key", "key"])
        #expect(sent.frames.compactMap { $0["down"] as? Bool } == [true, false, true, false])
        #expect(sent.frames.filter { $0["type"] as? String == "key" }.allSatisfy {
            $0["code"] as? String == "v" && ($0["modifiers"] as? [String: Bool])?["meta"] == true
        })
        #expect(pasteboard.reads == 1)
    }

    @Test func pasteWithoutUsableContentPressesNothing() async {
        let (socket, pasteboard, sent) = session(syncs: false)
        defer { socket.close() }
        await socket.pastePhoneClipboard()
        #expect(socket.clipboardNotice != nil)
        pasteboard.string = String(repeating: "x", count: DesktopClipboardBridge.maxTextBytes + 1)
        await socket.pastePhoneClipboard()
        pasteboard.image = UIImage()
        await socket.pastePhoneClipboard()
        #expect(sent.frames.isEmpty)
    }

    @Test func watchingNeverTouchesThePhoneClipboard() async throws {
        let (socket, pasteboard, sent) = session(controlling: false)
        defer { socket.close() }
        await socket.syncPhoneClipboard()
        pasteboard.string = "私人内容"
        await socket.syncPhoneClipboard()
        await socket.pastePhoneClipboard()
        try await socket.receivePreviewControl(["type": "clipboard_sync", "text": "来自电脑"])
        #expect(pasteboard.reads == 0)
        #expect(sent.frames.isEmpty)
        #expect(pasteboard.string == "私人内容")
    }

    @Test func withSyncOffOnlyAnExplicitRequestChangesThePhone() async throws {
        let (socket, pasteboard, sent) = session(syncs: false)
        defer { socket.close() }
        pasteboard.string = "手机"
        await socket.syncPhoneClipboard()
        try await socket.receivePreviewControl(["type": "clipboard_sync", "text": "电脑"])
        #expect(sent.texts.isEmpty)
        #expect(pasteboard.string == "手机")
        socket.requestClipboard()
        try await socket.receivePreviewControl(["type": "clipboard_sync", "text": "电脑"])
        #expect(pasteboard.string == "电脑")
    }

    @Test(arguments: ["INPUT_FAILED", "INVALID_REQUEST"])
    func askingForAMacClipboardWithoutTextKeepsControl(_ code: String) async throws {
        let (socket, pasteboard, _) = session()
        defer { socket.close() }
        let refusal = ["type": "error", "code": code, "capability": "screen.control"]
        pasteboard.string = "手机"
        socket.requestClipboard()
        try await socket.receivePreviewControl(refusal)
        #expect(socket.controlActive)
        #expect(socket.desiredControlActive)
        #expect(socket.issue == nil)
        #expect(socket.clipboardNotice != nil)
        #expect(pasteboard.string == "手机")

        // Only the answer to the request is tolerated, not later refusals.
        try await socket.receivePreviewControl(refusal)
        #expect(!socket.controlActive)
    }

    @Test func largePhotosAreScaledAndKeepTheirOrientation() async throws {
        let width = 1_400, height = 700
        var generator = SystemRandomNumberGenerator()
        let noise = Data((0 ..< width * height * 4).map { _ in UInt8.random(in: 0 ... 255, using: &generator) })
        let provider = try #require(CGDataProvider(data: noise as CFData))
        let pixels = try #require(CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent))
        let photo = UIImage(cgImage: pixels, scale: 1, orientation: .right)
        let limit = 1_500_000
        let data = try #require(await DesktopClipboardBridge.png(from: photo, limit: limit))
        let decoded = try #require(UIImage(data: data)?.cgImage)
        #expect(data.count <= limit)
        #expect(decoded.height == 640)
        #expect(decoded.width == 320)
        #expect(await DesktopClipboardBridge.png(from: photo, limit: 10) == nil)
    }
}
