import Testing
import UIKit
@testable import SeRemote

@MainActor
@Suite("Desktop hybrid controls")
struct DesktopHybridControlTests {
    private let bounds = CGRect(x: 0, y: 0, width: 400, height: 400)
    private let point = CGPoint(x: 100, y: 200)

    private func canvas(_ pointer: DesktopPointerController, zoom: CGFloat = 1) throws -> DesktopCanvasUIView {
        let view = DesktopCanvasUIView(frame: bounds)
        view.pointerController = pointer
        let frame = try #require(DesktopShotGeometryTests.makeImage(width: 400, height: 400))
        view.configure(frame: .image(frame), displayID: "A", cursorHidden: true, mode: .trackpad,
                       acceptsInput: true, zoom: zoom)
        view.layoutIfNeeded()
        return view
    }

    @Test func trackpadRepaintsArrowTipBeforeNextLayout() throws {
        let pointer = DesktopPointerController()
        let view = try canvas(pointer)
        let layer = try #require(view.layer.sublayers?.compactMap { $0 as? CAShapeLayer }.first)
        let moved = pointer.move(delta: CGSize(width: 20, height: -20), for: "A")
        #expect(layer.position == CGPoint(x: moved.x * 400, y: moved.y * 400))
        let path = try #require(layer.path)
        #expect(path.boundingBox == CGRect(x: 0, y: 0, width: 9, height: 13.5))
        #expect(path.currentPoint == .zero)
    }

    @Test func inputV2IsOfferedEvenOverReliableTransport() {
        let capabilities = DesktopCapabilities.capabilitiesObject(.offering(datagramsAvailable: false))
        #expect(capabilities["inputV2"] as? Bool == true)
        #expect(!DesktopCapabilities.model(from: [:]).inputV2)
        #expect(DesktopCapabilities.model(from: capabilities).inputV2)
    }

    @Test func hostCannotEnableInputV2WithoutClientOffer() throws {
        var negotiation = DesktopCapabilities.Negotiation()
        let info = try #require(socket(v2: false).info)
        _ = negotiation.begin(info: info, offering: .init(), requestId: "id")
        let model = negotiation.receive(["type": "desktop_capabilities_ok", "requestId": "id",
                                         "version": 1, "capabilities": ["inputV2": true]])
        #expect(model?.inputV2 == false)
    }

    @Test func dragPauseKeepsLocalPointerAndCancellationBalancesButton() throws {
        let pointer = DesktopPointerController()
        let view = try canvas(pointer)
        var messages: [DesktopInputMessage] = []
        view.onInput = { messages.append($0) }
        view.begin(fingers: 1, at: point, span: 0, time: 0)
        view.move(at: CGPoint(x: 150, y: 200), span: 0, time: 0.6)
        pointer.align(to: .zero, for: "A", sampledAt: ProcessInfo.processInfo.systemUptime + 1)
        #expect(pointer.pointer(for: "A") == CGPoint(x: 0.375, y: 0.5))
        view.cancelInteraction()
        view.cancelInteraction()
        #expect(messages.filter { $0 == .button(button: "left", down: false) }.count == 1)
    }

    @Test func scrollRailNeverClicksAndTrackpadIgnoresPinch() {
        let view = DesktopTouchSurface(frame: bounds)
        view.displayID = "A"
        view.acceptsInput = true
        view.pointerController = DesktopPointerController()
        var messages: [DesktopInputMessage] = []
        view.onInput = { messages.append($0) }
        view.begin(fingers: 2, at: point, span: 20, time: 0)
        view.move(at: point, span: 70, time: 0.1)
        view.finish(time: 0.2)
        view.isScrollRail = true
        view.begin(fingers: 1, at: point, span: 0, time: 1)
        view.finish(time: 1.1)
        view.begin(fingers: 1, at: point, span: 0, time: 2)
        view.move(at: CGPoint(x: 102, y: 202), span: 0, time: 2.1)
        view.finish(time: 2.2)
        #expect(messages == [.scroll(display: "A", dx: 0, dy: -2)])
    }

    @Test func buttonAloneRenewsUntilRelease() {
        let socket = socket(v2: true)
        var frames: [[String: Any]] = []
        socket.onPreviewInput = { frames.append($0) }
        socket.send(.button(button: "left", down: true))
        socket.renewInputLease()
        socket.send(.button(button: "left", down: false))
        socket.renewInputLease()
        #expect(frames.compactMap { $0["type"] as? String } == ["button", "modifiers", "button"])
    }

    @Test(arguments: [false, true]) func tapsDragsAndSwipes(pad: Bool) throws {
        let pointer = DesktopPointerController()
        let canvas = try canvas(pointer)
        let view: DesktopTouchSurface = pad ? DesktopTouchSurface(frame: bounds) : canvas
        view.pointerController = pointer
        view.displayID = "A"
        view.acceptsInput = true
        var messages: [DesktopInputMessage] = []
        view.onInput = { messages.append($0) }
        let u = pad ? 0.5 : 0.25
        for duration in [0.1, 0.2, 0.6] {
            view.begin(fingers: 1, at: point, span: 0, time: 0)
            view.finish(time: duration)
            #expect(messages == [.pointer(display: "A", u: u, v: 0.5),
                                 .click(display: "A", button: duration > 0.5 ? "right" : "left", count: 1)])
            messages.removeAll()
        }
        view.begin(fingers: 2, at: point, span: 40, time: 0)
        view.finish(time: 0.1)
        #expect(messages.last == .click(display: "A", button: "right", count: 1))
        messages.removeAll()
        view.begin(fingers: 1, at: point, span: 0, time: 0)
        view.move(at: CGPoint(x: 150, y: 200), span: 0, time: 0.6)
        view.finish(time: 0.7)
        #expect(messages == [.pointer(display: "A", u: u, v: 0.5), .button(button: "left", down: true),
                             .pointer(display: "A", u: u + 0.125, v: 0.5), .button(button: "left", down: false)])
        messages.removeAll()
        view.begin(fingers: 1, at: point, span: 0, time: 1)
        view.move(at: CGPoint(x: 100, y: 100), span: 0, time: 1.1)
        view.finish(time: 1.2)
        #expect(messages == [.pointer(display: "A", u: u + 0.125, v: 0.25)])
    }

    @Test func twoFingerWinnerCannotChangeUntilAllLift() throws {
        let view = try canvas(DesktopPointerController())
        var messages: [DesktopInputMessage] = []
        var zoom: CGFloat = 1
        view.onInput = { messages.append($0) }
        view.onZoomChanged = { zoom = $0 }
        view.begin(fingers: 2, at: point, span: 50, time: 0)
        view.move(at: CGPoint(x: 100, y: 210), span: 50, time: 0.1)
        view.move(at: CGPoint(x: 100, y: 220), span: 100, time: 0.2)
        view.finish(time: 1)
        #expect(zoom == 1)
        #expect(messages == Array(repeating: .scroll(display: "A", dx: 0, dy: -10), count: 2))
        messages.removeAll()
        view.begin(fingers: 2, at: point, span: 50, time: 2)
        view.move(at: point, span: 100, time: 2.1)
        view.move(at: CGPoint(x: 100, y: 300), span: 100, time: 2.2)
        view.finish(time: 3)
        #expect(zoom == 2)
        #expect(messages.isEmpty)
    }

    @Test func trackpadFollowsButManualPanStaysUntilRecovery() throws {
        let pointer = DesktopPointerController()
        let view = try canvas(pointer, zoom: 2)
        let arrow = try #require(view.layer.sublayers?.compactMap { $0 as? CAShapeLayer }.first)
        pointer.move(delta: CGSize(width: 300, height: 300), for: "A")
        #expect(bounds.contains(arrow.position))
        view.begin(fingers: 1, at: point, span: 0, time: 1)
        view.move(at: CGPoint(x: 390, y: 200), span: 0, time: 1.1)
        view.finish(time: 1.2)
        #expect(!bounds.contains(arrow.position))
        var last: DesktopInputMessage?
        view.onInput = { last = $0 }
        view.recoverPointer()
        #expect(arrow.position == CGPoint(x: 200, y: 200))
        let target = pointer.pointer(for: "A")
        #expect(target.x < 0.5)
        #expect(last == .pointer(display: "A", u: target.x, v: target.y))
    }

    @Test func staleEchoDoesNotPullBackMovingPointer() throws {
        let pointer = DesktopPointerController()
        let view = try canvas(pointer)
        let now = ProcessInfo.processInfo.systemUptime
        pointer.move(delta: CGSize(width: 20, height: 0), for: "A")
        let sample = DesktopCursorTracker.Sample(epoch: 1, seq: 1, u: 0.1, v: 0.2, visible: true,
                                                 shape: .arrow, acceptedAt: now)
        view.updateOverlays(sample: sample, sampledAt: now, separateCursor: true, loupeEnabled: false)
        #expect(pointer.pointer(for: "A").x == 0.55)
        let visible = view.layer.sublayers?.compactMap { $0 as? CAShapeLayer }.filter { !$0.isHidden }
        #expect(visible?.count == 1)
        #expect(abs((visible?.first?.position.x ?? 0) - 220) < 0.001)
        pointer.align(to: .zero, for: "A", sampledAt: now + 1)
        #expect(pointer.pointer(for: "A") == .zero)
    }

    private func socket(v2: Bool) -> DesktopSocket {
        let socket = DesktopSocket()
        socket.setPreviewDisplays(["A", "B"].map {
            DesktopDisplay(id: $0, name: $0, pixelWidth: 400, pixelHeight: 400,
                           scale: 1, originX: 0, originY: 0, isPrimary: $0 == "A")
        })
        socket.setPreviewInfo(DesktopInfo(supported: true, viewEnabled: true, controlEnabled: true,
            permissions: .init(screenRecording: true, accessibility: true), displays: [], codecs: ["jpeg"],
            streamFeatures: nil, desktopCapsVersion: 1, hostState: nil, wakeTarget: nil))
        socket.setPreviewCapabilities(v2 ? .offered : nil)
        socket.setPreviewState(.streaming)
        socket.setPreviewVisible(true)
        socket.setControlActive(true)
        return socket
    }

    @Test(arguments: [false, true]) func optionRightClickSurvivesKeyboardDismissal(v2: Bool) {
        let socket = socket(v2: v2)
        var frames: [[String: Any]] = []
        socket.onPreviewInput = { frames.append($0) }
        socket.keyboard.toggleLock(.alt)
        let bridge = DesktopKeyboardTextView()
        bridge.modifiers = { socket.keyboard.activeModifiers }
        bridge.textViewDidEndEditing(bridge)
        #expect(bridge.modifiers?().alt == true)
        socket.send(.pointer(display: "A", u: 0.25, v: 0.5))
        socket.send(.click(display: "A", button: "right", count: 1))
        #expect(socket.keyboard.alt == .locked)
        socket.keyboard.resetAll()
        let types = frames.compactMap { $0["type"] as? String }
        if v2 {
            #expect(types == ["modifiers", "pointer", "click", "modifiers"])
            #expect(frames.compactMap { ($0["modifiers"] as? [String: Bool])?["alt"] } == [true, true, false])
            #expect(frames.last(where: { $0["type"] as? String == "click" })?["u"] as? Double == 0.25)
        } else {
            #expect(types == ["pointer", "key", "click", "key"])
            #expect(frames.compactMap { $0["down"] as? Bool } == [true, false])
            #expect(frames.compactMap { $0["code"] as? String } == ["Alt", "Alt"])
            #expect(frames.filter { $0["type"] as? String == "click" }.allSatisfy {
                Set($0.keys) == ["type", "display", "button", "count"]
            })
        }
    }

    @Test(arguments: [false, true]) func stickyKeysClearAfterKeyOrClick(v2: Bool) {
        let socket = socket(v2: v2)
        var frames: [[String: Any]] = []
        socket.onPreviewInput = { frames.append($0) }
        socket.keyboard.tap(.shift, at: 1)
        for down in [true, false] { socket.send(.key(code: "a", down: down, modifiers: .init())) }
        #expect(socket.keyboard.shift == .off)
        let keys = frames.filter { $0["type"] as? String == "key" }
        #expect(keys.count == 2)
        #expect(keys.allSatisfy { ($0["modifiers"] as? [String: Bool])?["shift"] == true })
        #expect(keys.allSatisfy { v2 ? $0["physical"] as? Bool == true : $0["physical"] == nil })
        socket.keyboard.tap(.meta, at: 2)
        socket.send(.click(display: "A", button: "left", count: 1))
        #expect(!socket.keyboard.hasAnyActive)
    }

    @Test(arguments: [false, true]) func tinyScrollDeltasSurviveAndUseNegotiatedUnit(v2: Bool) {
        let socket = socket(v2: v2)
        var frames: [[String: Any]] = []
        socket.onPreviewInput = { frames.append($0) }
        socket.keyboard.toggleLock(.alt)
        for _ in 0..<80 { socket.send(.scroll(display: "A", dx: 0.125, dy: -0.25)) }
        let scrolls = frames.filter { $0["type"] as? String == "scroll" }
        #expect(scrolls.compactMap { $0["dx"] as? Int }.reduce(0, +) == 10)
        #expect(scrolls.compactMap { $0["dy"] as? Int }.reduce(0, +) == -20)
        #expect(scrolls.allSatisfy { frame in
            if v2 { return frame["unit"] as? String == "pixel" && (frame["modifiers"] as? [String: Bool])?["alt"] == true }
            return frame["unit"] == nil && frame["modifiers"] == nil
        })
        socket.close()
    }

    @Test(arguments: ["background", "disconnect", "watch", "display"], [false, true])
    func interruptionsReleaseDragAndModifiers(reason: String, v2: Bool) {
        let socket = socket(v2: v2)
        var frames: [[String: Any]] = []
        socket.onPreviewInput = { frames.append($0) }
        socket.keyboard.toggleLock(.alt)
        socket.send(.pointer(display: "A", u: 0.25, v: 0.5))
        socket.send(.button(button: "left", down: true))
        socket.renewInputLease()
        switch reason {
        case "background": socket.handleLifecycle(isBackground: true)
        case "disconnect": socket.close()
        case "display": socket.selectDisplay("B")
        default: socket.setControlActive(false)
        }
        let count = frames.count
        socket.renewInputLease()
        socket.suspendControl()
        #expect(count == frames.count)
        #expect(!socket.keyboard.hasAnyActive)
        let buttons = frames.filter { $0["type"] as? String == "button" }
        #expect(buttons.compactMap { $0["down"] as? Bool } == [true, false])
        if v2 {
            #expect(buttons.allSatisfy { $0["display"] as? String == "A" && $0["v"] as? Double == 0.5 })
            let holds = frames.filter { $0["type"] as? String == "modifiers" }
            #expect(holds.compactMap { ($0["modifiers"] as? [String: Bool])?["alt"] } == [true, true, false])
        } else {
            #expect(buttons.allSatisfy { Set($0.keys) == ["button", "type", "down"] })
            #expect(frames.compactMap { $0["type"] as? String } == ["pointer", "key", "button", "button", "key"])
        }
    }
}
