import UIKit

/// Both input surfaces use the same touch lifetime. In particular the first
/// lift ends a two-finger action, but cannot turn it into a one-finger tap.
class DesktopTouchSurface: UIView {
    var displayID: String?
    var acceptsInput = false
    var pointerController: DesktopPointerController?
    var onInput: ((DesktopInputMessage) -> Void)?
    var onKeyboard: (() -> Void)?
    var onSystemKey: ((DesktopCapabilities.SystemKey) -> Void)?
    var onDrop: (() -> Void)?
    var dragLocked = false
    var isScrollRail = false
    /// What a single finger stands for on the inset pad.
    var fingerMode = DesktopTrackpadFingerMode.single

    private enum Action { case pending, move, drag, scroll, zoom, swipe, ignored }
    private var action = Action.pending
    private var contacts: [ObjectIdentifier: CGPoint] = [:]
    private var fingers = 0
    private var anchor = CGPoint.zero
    private var span: CGFloat = 0
    private var started: TimeInterval = 0
    private var lastMove: TimeInterval = 0
    private var velocity = CGSize.zero
    private var swipe = DesktopTrackpadSequencer()
    private var ownsButton = false
    private var draining = false
    /// The first finger already moved before the others landed: not a tap.
    private var joined = false
    /// One finger of a pinch is still down, so the other may land again.
    private var pinchHeld = false

    /// A locked left button always drags, whatever the finger stands for.
    private var mode: DesktopTrackpadFingerMode { dragLocked ? .single : fingerMode }

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var centroid: CGPoint {
        let count = CGFloat(contacts.count)
        return contacts.values.reduce(.zero) { CGPoint(x: $0.x + $1.x / count, y: $0.y + $1.y / count) }
    }

    private var distance: CGFloat {
        guard contacts.count == 2, let point = contacts.values.first else { return 0 }
        let center = centroid
        return 2 * hypot(center.x - point.x, center.y - point.y)
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches { contacts[ObjectIdentifier(touch)] = touch.location(in: self) }
        let resumesPinch = pinchHeld && contacts.count == 2
        if resumesPinch { draining = false }
        guard !draining else { return }
        begin(fingers: contacts.count, at: centroid, span: distance, time: event?.timestamp ?? 0)
        if resumesPinch { action = .zoom }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard !draining, fingers > 0 else {
            for touch in touches { contacts[ObjectIdentifier(touch)] = touch.location(in: self) }
            return
        }
        if fingers == 1, let touch = touches.first {
            for sample in event?.coalescedTouches(for: touch) ?? [touch] {
                let location = sample.location(in: self)
                contacts[ObjectIdentifier(touch)] = location
                move(at: location, span: 0, time: sample.timestamp)
            }
        } else {
            // Sample both fingers together: updating just one half of a pinch
            // would briefly look like a scroll and lock the wrong action.
            for touch in touches { contacts[ObjectIdentifier(touch)] = touch.location(in: self) }
            move(at: centroid, span: distance, time: event?.timestamp ?? 0)
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        let pinched = pinchHeld || action == .zoom
        if !draining, fingers > 0 {
            for touch in touches { contacts[ObjectIdentifier(touch)] = touch.location(in: self) }
            let time = event?.timestamp ?? 0
            move(at: centroid, span: distance, time: time)
            finish(time: time)
        }
        for touch in touches { contacts.removeValue(forKey: ObjectIdentifier(touch)) }
        draining = !contacts.isEmpty
        pinchHeld = pinched && contacts.count == 1
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        cancelInteraction()
    }

    func begin(fingers count: Int, at point: CGPoint, span: CGFloat, time: TimeInterval) {
        if fingers == 0 { joined = false }
        if fingers > 0, action != .pending {
            // The first finger often drifts a little before the second lands.
            let drifted = fingers == 1 && !ownsButton
            finish(time: time, cancelled: true)
            guard drifted else {
                draining = true
                return
            }
            joined = true
        }
        stopGlide()
        fingers = count
        action = .pending
        anchor = point
        self.span = span
        started = time
        lastMove = time
        velocity = .zero
        if fingers == 3 || (fingers == 1 && mode == .multiFinger) {
            swipe = DesktopTrackpadSequencer()
            _ = swipe.handle(.setFingerMode(mode))
            _ = swipe.handle(.moved(fingers: fingers, location: point, delta: .zero))
        }
    }

    /// Nil while the fingers have not made clear what they do. A finger moving
    /// next to a resting one changes the span by at most twice the centroid's
    /// travel, and a scroll whose fingers report one by one starts out the same.
    private static func twoFingerAction(travel: CGFloat, spread: CGFloat) -> Action? {
        if spread > travel {
            return spread >= (spread > 2.5 * travel ? 6 : 12) ? .zoom : nil
        }
        return travel >= 3 ? .scroll : nil
    }

    func move(at point: CGPoint, span newSpan: CGFloat, time: TimeInterval) {
        guard fingers > 0, action != .ignored else { return }
        let delta = CGSize(width: point.x - anchor.x, height: point.y - anchor.y)
        let travel = hypot(delta.width, delta.height)
        let spread = abs(newSpan - span)
        guard travel > 0 || spread > 0 else { return }
        if action == .pending {
            if isScrollRail { action = .scroll }
            else if fingers == 2 {
                guard let winner = Self.twoFingerAction(travel: travel, spread: spread) else { return }
                action = winner
            } else if fingers == 1 {
                guard travel >= 4 else { return }
                if mode == .twoFinger {
                    action = .scroll
                } else if mode == .multiFinger {
                    action = .swipe
                } else if mode == .threeFinger || time - started >= 0.45, !dragLocked, acceptsInput {
                    guard position(at: anchor, clamped: false) else { action = .ignored; return }
                    sendPointer()
                    onInput?(.button(button: "left", down: true))
                    ownsButton = true
                    action = .drag
                } else { action = .move }
            } else if fingers == 3 {
                guard travel >= 4 else { return }
                action = .swipe
            } else { action = .ignored }
        }
        switch action {
        case .swipe:
            if acceptsInput {
                for output in swipe.handle(.moved(fingers: fingers, location: point, delta: delta)) {
                    if case .systemKey(let key) = output { onSystemKey?(key) }
                }
            }
        case .move, .drag:
            if action == .move, panIfZoomed(delta) { break }
            guard acceptsInput else { return }
            pointerController?.movingSurface = self
            if action != .drag || !position(at: point, clamped: true) {
                pointerController?.move(delta: delta, for: displayID)
            }
            sendPointer()
            movedPointer(delta)
        case .scroll:
            let scroll = CGSize(width: isScrollRail ? 0 : -delta.width, height: -delta.height)
            if acceptsInput, let displayID {
                if scroll != .zero { onInput?(.scroll(display: displayID, dx: scroll.width, dy: scroll.height)) }
                if time > lastMove {
                    velocity = CGSize(width: scroll.width / (time - lastMove), height: scroll.height / (time - lastMove))
                }
            } else { _ = panIfZoomed(delta) }
        case .zoom:
            if span > 0 { magnify(newSpan / span, center: point, translation: delta) }
        case .pending, .ignored: break
        }
        lastMove = time
        anchor = point
        span = newSpan
    }

    func finish(time: TimeInterval, cancelled: Bool = false) {
        defer { fingers = 0; action = .pending; ownsButton = false }
        if pointerController?.movingSurface === self { pointerController?.movingSurface = nil }
        if ownsButton { onInput?(.button(button: "left", down: false)) }
        guard !cancelled, acceptsInput, !isScrollRail else { return }
        if action == .scroll, time - lastMove < 0.08 { glide(velocity) }
        guard action == .pending, !joined else { return }
        if fingers == 3 { onKeyboard?() }
        if fingers == 1, mode == .multiFinger { onSystemKey?(.allWindows); return }
        if fingers == 1 || fingers == 2 {
            let right = fingers == 2 || mode == .twoFinger || time - started >= 0.45
            click(at: anchor, button: right ? .right : .left)
        }
    }

    func cancelInteraction() {
        finish(time: 0, cancelled: true)
        contacts.removeAll()
        draining = false
        pinchHeld = false
        stopGlide()
    }

    /// Dismantling a view during a SwiftUI update may need to end a drag.
    /// Display/control handoffs have already released the old socket inputs.
    func detach() {
        let release = ownsButton ? onInput : nil
        ownsButton = false
        cancelInteraction()
        if let release { Task { @MainActor in release(.button(button: "left", down: false)) } }
    }

    func click(at point: CGPoint?, button: DesktopMouseButton) {
        guard acceptsInput, let displayID else { return }
        if dragLocked, button == .left { onDrop?(); return }
        if let point, !position(at: point, clamped: false) { return }
        sendPointer()
        onInput?(.click(display: displayID, button: button.wire, count: 1))
    }

    func sendPointer() {
        guard acceptsInput, let displayID, let pointer = pointerController?.pointer(for: displayID) else { return }
        onInput?(.pointer(display: displayID, u: pointer.x, v: pointer.y))
    }

    /// The inset pad has no absolute coordinate system, zoom or inertia.
    func position(at point: CGPoint, clamped: Bool) -> Bool { !clamped }
    func movedPointer(_ delta: CGSize) {}
    func panIfZoomed(_ delta: CGSize) -> Bool { false }
    func magnify(_ factor: CGFloat, center: CGPoint, translation: CGSize) {}
    func glide(_ velocity: CGSize) {}
    func stopGlide() {}
}
