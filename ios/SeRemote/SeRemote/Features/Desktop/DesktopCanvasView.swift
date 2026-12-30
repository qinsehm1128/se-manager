import AVFoundation
import ImageIO
import SwiftUI
import UIKit

struct DesktopCanvasView: UIViewRepresentable {
    /// Zero-copy video frames (`.sampleBuffer`) and JPEG composites (`.image`).
    let frame: DesktopRenderedFrame?
    let displayID: String?
    /// True when the host hides the OS cursor (`meta.cursorHidden`), so the
    /// canvas must draw a visible virtual cursor instead of a subtle hint.
    var cursorHidden = false
    /// Monitor topology for edge-trigger traversal; empty keeps it disabled.
    var displays: [DesktopDisplay] = []
    let mode: DesktopInteractionMode
    let acceptsInput: Bool
    var allowsNavigation = true
    var zoom: CGFloat?
    /// Fit (letterbox) or Fill (crop to fill, 裁剪铺满).
    var contentMode: DesktopCanvasContentMode = .fit
    /// Left button held by Drag Lock: drags only move the pointer.
    var dragLocked = false
    /// Enables inertial glide after a two-finger scroll ends.
    var inertialScrolling = true
    let onInput: (DesktopInputMessage) -> Void
    let onKeyboard: () -> Void
    /// Reports a local zoom change (pinch or two-finger double-tap).
    var onZoomChanged: ((CGFloat) -> Void)?
    /// 120 ms push against a monitor edge: switch displays and seed the target
    /// pointer at the landing coordinate (keeps the control session alive).
    var onAutoSwitchDisplay: ((String, CGPoint) -> Void)?
    /// The video layer failed or the app returned from background: ask the
    /// socket for a fresh keyframe.
    var onNeedsKeyframe: (() -> Void)?

    func makeUIView(context: Context) -> DesktopCanvasUIView { DesktopCanvasUIView() }

    func updateUIView(_ view: DesktopCanvasUIView, context: Context) {
        view.onInput = onInput
        view.onKeyboard = onKeyboard
        view.onZoomChanged = onZoomChanged
        view.onAutoSwitchDisplay = onAutoSwitchDisplay
        view.onNeedsKeyframe = onNeedsKeyframe
        view.configure(
            frame: frame,
            displayID: displayID,
            cursorHidden: cursorHidden,
            displays: displays,
            mode: mode,
            acceptsInput: acceptsInput,
            allowsNavigation: allowsNavigation,
            zoom: zoom,
            contentMode: contentMode,
            dragLocked: dragLocked,
            inertialScrolling: inertialScrolling
        )
    }

    static func dismantleUIView(_ view: DesktopCanvasUIView, coordinator: ()) { view.detach() }
}

/// JPEG composites go straight into CALayer.contents while H.264/HEVC
/// CMSampleBuffers are enqueued into AVSampleBufferDisplayLayer, so video
/// frames reach the screen with zero CPU memcpy.
final class DesktopCanvasUIView: DesktopTouchSurface {
    private let frameLayer = CALayer()
    /// Zero-copy video surface; mirrors `frameLayer`'s frame and gravity.
    private let displayLayer = AVSampleBufferDisplayLayer()
    private let detail = DesktopZoomDetailOverlay()
    private let cursorLayer = CAShapeLayer()
    /// T6 loupe: magnifies the real remote pointer; hidden unless enabled and fresh.
    private let loupeLayer = CALayer()
    private var loupeCropFrame: AnyObject?
    private var loupeCropSource: CGRect?
    /// T15 overlay cursor (separateV1): shape + position from `0x17`.
    private let overlayCursorLayer = CAShapeLayer()
    private var viewports: [String: DesktopLocalViewport] = [:]
    override var pointerController: DesktopPointerController? {
        didSet {
            if oldValue?.canvas === self { oldValue?.canvas = nil }
            pointerController?.canvas = self
        }
    }
    var onLoupeToggle: (() -> Void)?
    private var loupeEnabled = true
    private var separateCursor = false
    private var cursorSample: DesktopCursorTracker.Sample?
    private var cursorSampledAt: TimeInterval?
    private var enqueuedPixelBuffer: CVPixelBuffer?
    /// Size of what is actually on screen. While video is displayed this is
    /// owned by the live frame (`enqueueDirectFrame`), not by the socket's
    /// frozen observable frame; readable by tests asserting no regression.
    private(set) var imageSize = CGSize.zero
    private var cursorHidden = false
    private var displays: [DesktopDisplay] = []
    private var edgeTracker = DesktopEdgeSwitchTracker()
    private var videoDisplayed = false
    /// Identity of the last enqueued sample buffer, so unrelated SwiftUI
    /// updates never enqueue the same frame twice.
    private var enqueuedBufferKey: UnsafeMutableRawPointer?
    /// Host sequence of the newest video frame this layer has shown. Every
    /// later direct frame must be strictly greater; nothing (least of all a
    /// SwiftUI pass) may move it backwards. Reset whenever the layer is flushed.
    private(set) var lastEnqueuedVideoSequence: UInt64?
    /// Test telemetry: how many sample buffers actually reached the display
    /// layer. A stale SwiftUI `configure(frame:)` must never move it.
    private(set) var videoEnqueueCount = 0
    /// Pixel buffer currently on the display layer (tests assert a stale
    /// configure never swapped it for the frozen first frame).
    var displayedPixelBuffer: CVPixelBuffer? { enqueuedPixelBuffer }
    private var mode: DesktopInteractionMode = .trackpad
    private var allowsNavigation = true
    private var appliedZoom: CGFloat?
    private var canvasContentMode: DesktopCanvasContentMode = .fit
    private var inertialScrolling = true
    private var momentum = DesktopScrollMomentum()
    private var displayLink: CADisplayLink?
    private var lastMomentumStep: CFTimeInterval = 0
    var onZoomChanged: ((CGFloat) -> Void)?
    var onAutoSwitchDisplay: ((String, CGPoint) -> Void)?
    var onNeedsKeyframe: (() -> Void)?
    /// Registration token in the shared direct frame sink (video frames
    /// arrive here without a SwiftUI pass). Main canvas and fullscreen each own one.
    private var frameSinkToken: UUID?
    /// Geometry the last layout was computed for; drives change-gated layout.
    private var laidOutImageSize = CGSize.zero
    private var laidOutBounds: CGRect = .zero
    private var laidOutContentMode: DesktopCanvasContentMode = .fit
    private var laidOutViewportKey: String = ""
    private var appliedAccessibilityInput: Bool?
    /// Highest frame rate the display link may run at (ProMotion 120 Hz when the
    /// preset asks for 120 fps; 60 Hz otherwise).
    var preferredDisplayRate: Int = 60 {
        didSet {
            guard preferredDisplayRate != oldValue, let displayLink else { return }
            applyFrameRateRange(to: displayLink)
        }
    }

    private var viewport: DesktopLocalViewport {
        get { displayID.flatMap { viewports[$0] } ?? DesktopLocalViewport(contentMode: canvasContentMode) }
        set { if let displayID { viewports[displayID] = newValue } }
    }
    private var pointer: CGPoint {
        pointerController?.pointer(for: displayID) ?? CGPoint(x: 0.5, y: 0.5)
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        pointerController = DesktopPointerController()
        clipsToBounds = true
        layer.addSublayer(frameLayer)
        frameLayer.contentsGravity = .resize
        frameLayer.magnificationFilter = .linear
        frameLayer.minificationFilter = .linear
        // The video layer sits above the JPEG layer and mirrors its geometry, so
        // H.264/HEVC frames can be enqueued with zero CPU memcpy.
        layer.addSublayer(displayLayer)
        displayLayer.videoGravity = .resize
        displayLayer.backgroundColor = UIColor.clear.cgColor
        displayLayer.isHidden = true
        layer.addSublayer(detail.layer)
        cursorLayer.fillColor = UIColor.white.withAlphaComponent(0.25).cgColor
        cursorLayer.strokeColor = UIColor.white.cgColor
        cursorLayer.lineWidth = 2
        cursorLayer.shadowColor = UIColor.black.cgColor
        cursorLayer.shadowOpacity = 0.8
        cursorLayer.shadowRadius = 2
        layer.addSublayer(cursorLayer)
        // T6 loupe sits above the local cursor hint; T15 overlay above that.
        loupeLayer.cornerRadius = DesktopPointerLoupe.diameter / 2
        loupeLayer.masksToBounds = true
        loupeLayer.contentsGravity = .resize
        loupeLayer.borderWidth = 1.5
        loupeLayer.borderColor = UIColor.white.withAlphaComponent(0.4).cgColor
        loupeLayer.shadowColor = UIColor.black.cgColor
        loupeLayer.shadowOpacity = 0.4
        loupeLayer.shadowRadius = 12
        loupeLayer.shadowOffset = CGSize(width: 0, height: 4)
        loupeLayer.isHidden = true
        layer.addSublayer(loupeLayer)
        overlayCursorLayer.fillColor = UIColor.white.cgColor
        overlayCursorLayer.strokeColor = UIColor.black.withAlphaComponent(0.9).cgColor
        overlayCursorLayer.lineWidth = 1
        overlayCursorLayer.shadowColor = UIColor.black.cgColor
        overlayCursorLayer.shadowOpacity = 0.85
        overlayCursorLayer.shadowRadius = 1
        overlayCursorLayer.isHidden = true
        layer.addSublayer(overlayCursorLayer)
        isAccessibilityElement = true
        accessibilityLabel = String(localized: "Remote desktop canvas")
        accessibilityHint = String(localized: "Use the toolbar to enable control or show gesture help.")

        // A backgrounded app flushes its video layer and requests a keyframe on
        // return; iOS otherwise shows the stale last frame or a failed layer.
        NotificationCenter.default.addObserver(
            self, selector: #selector(suspendDetail),
            name: UIApplication.willResignActiveNotification, object: nil)
        NotificationCenter.default.addObserver(
            self, selector: #selector(handleForegroundReturn),
            name: UIApplication.didBecomeActiveNotification, object: nil)
        // iOS 18+ AVSampleBufferVideoRenderer can flip `requiresFlushToResumeDecoding`
        // while `status` remains `.rendering` (e.g. GPU preemption, notification
        // banner, focus transition); flush immediately so enqueues never freeze silently.
        NotificationCenter.default.addObserver(
            self, selector: #selector(handleRendererRequiresFlush),
            name: AVSampleBufferVideoRenderer.requiresFlushToResumeDecodingDidChangeNotification,
            object: displayLayer.sampleBufferRenderer)
        // Direct frame delivery: the worker's MainActor hop lands here without
        // going through SwiftUI. Weakly held, so dismantle needs no bookkeeping.
        frameSinkToken = DesktopFrameSinkRegistry.shared.register(self)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    isolated deinit {
        NotificationCenter.default.removeObserver(self)
        stopMomentum()
        if let frameSinkToken { DesktopFrameSinkRegistry.shared.unregister(id: frameSinkToken) }
    }

    // MARK: - Direct frame delivery (bypasses SwiftUI)

    /// Enqueues a decoded video frame straight into `AVSampleBufferDisplayLayer`.
    /// No `@Observable` write, no `updateUIView`, no `setNeedsLayout()`: the
    /// layer keeps its last computed frame and only the pixel buffer changes.
    /// The retained `enqueuedPixelBuffer` keeps the CALayer loupe working.
    ///
    /// `sequence` is the host's monotonic frame number. A frame at or below the
    /// one already shown is ignored outright, so an old frame can never
    /// overwrite a newer one or drag the presentation timestamps backwards.
    func enqueueDirectFrame(_ sampleBuffer: CMSampleBuffer, size: CGSize, sequence: UInt64? = nil) {
        if let sequence, let last = lastEnqueuedVideoSequence, sequence <= last { return }
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        prepareVideoRendererForEnqueue()
        let key = UnsafeMutableRawPointer(Unmanaged.passUnretained(pixelBuffer).toOpaque())
        if enqueuedBufferKey == key {
            // Same buffer already on screen; still advance the watermark so a
            // replayed older sequence keeps being rejected.
            if let sequence { lastEnqueuedVideoSequence = sequence }
            return
        }
        enqueuedBufferKey = key
        enqueuedPixelBuffer = pixelBuffer
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if !videoDisplayed {
            // First video frame: retire any JPEG composite underneath it.
            frameLayer.contents = nil
            displayLayer.isHidden = false
        }
        displayLayer.sampleBufferRenderer.enqueue(sampleBuffer)
        CATransaction.commit()
        videoDisplayed = true
        videoEnqueueCount += 1
        if let sequence { lastEnqueuedVideoSequence = sequence }
        // A resolution change re-lays out the surface once (cheap, rare).
        if size != imageSize, size != .zero {
            imageSize = size
            setNeedsLayout()
        }
        updateDetail(newFrame: true)
    }

    /// JPEG tiles (3–5 fps) still go through CALayer.contents, directly.
    func enqueueDirectImage(_ image: CGImage) {
        let changed = (frameLayer.contents as AnyObject?) !== image
        flushVideoLayer()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        frameLayer.contents = image
        CATransaction.commit()
        videoDisplayed = false
        let size = CGSize(width: image.width, height: image.height)
        if size != imageSize, size != .zero {
            imageSize = size
            setNeedsLayout()
        }
        if changed { updateDetail(newFrame: true) }
    }

    /// Empties both surfaces (display switch, disconnect, revoke).
    func clearDirectFrame() {
        detail.update(nil)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        flushVideoLayer()
        frameLayer.contents = nil
        CATransaction.commit()
        videoDisplayed = false
    }

    /// Whether neither the video nor the JPEG surface holds a frame (tests).
    var directFrameIsEmpty: Bool {
        !videoDisplayed && enqueuedPixelBuffer == nil && frameLayer.contents == nil
    }

    func configure(
        frame: DesktopRenderedFrame?,
        displayID: String?,
        cursorHidden: Bool = false,
        displays: [DesktopDisplay] = [],
        mode: DesktopInteractionMode,
        acceptsInput: Bool,
        allowsNavigation: Bool = true,
        zoom: CGFloat? = nil,
        contentMode: DesktopCanvasContentMode = .fit,
        dragLocked: Bool = false,
        inertialScrolling: Bool = true,
        detailProvider: ((String, CGRect) async throws -> Data)? = nil
    ) {
        let displayChanged = self.displayID != displayID
        if displayChanged || self.mode != mode || (self.acceptsInput && !acceptsInput) {
            detach()
        }
        if displayChanged {
            // A new display restarts video ancestry: drop the old layer content
            // and the pending dwell so the switch never ping-pongs.
            flushVideoLayer()
            edgeTracker.resetAll()
            cursorSample = nil
            cursorSampledAt = nil
            appliedZoom = nil
        }
        detail.provider = detailProvider
        self.displayID = displayID
        self.cursorHidden = cursorHidden
        self.displays = displays
        self.mode = mode
        self.acceptsInput = acceptsInput
        self.dragLocked = dragLocked
        self.inertialScrolling = inertialScrolling
        let frameSize = frame?.size ?? .zero
        if canvasContentMode != contentMode {
            canvasContentMode = contentMode
            var state = viewport
            state.contentMode = contentMode
            state.constrain(in: bounds, imageSize: frameSize == .zero ? imageSize : frameSize)
            viewport = state
        }
        if self.allowsNavigation && !allowsNavigation {
            var reset = viewport
            reset.pan = .zero
            reset.zoom = 1
            viewport = reset
            appliedZoom = nil
        }
        self.allowsNavigation = allowsNavigation
        if let zoom, appliedZoom != zoom, displayID != nil {
            var state = viewport
            state.zoom = zoom
            if zoom <= 1.001 { state.pan = .zero }
            state.constrain(in: bounds, imageSize: frameSize == .zero ? imageSize : frameSize)
            viewport = state
            appliedZoom = zoom
        }
        // The socket retains the last frame on reconnect and supplies only the
        // selected display's preview (or nil) when switching displays.
        let previousImage = frameLayer.contents as AnyObject?
        render(frame)
        // While video is on screen the live frame owns the surface size, not
        // the socket's observable frame: that one is frozen at the first frame
        // and must never drag the layout back to the old resolution.
        if !videoDisplayed {
            imageSize = frameSize
        }
        updateDetail(newFrame: previousImage !== (frameLayer.contents as AnyObject?))
        // Feed the shared pointer controller so a relative move from the inset
        // trackpad scales exactly like one on the feed.
        if displayID != nil, bounds.width > 0, bounds.height > 0 {
            pointerController?.updateRenderedImageSize(viewport.imageRect(in: bounds, imageSize: frameSize == .zero ? imageSize : frameSize).size)
        }
        accessibilityValue = acceptsInput ? String(localized: "Controlling") : String(localized: "View only")
        // Rebuild the custom actions only when input acceptance actually changed:
        // an unrelated SwiftUI pass (cursor, notice, stats) must not recreate them.
        if appliedAccessibilityInput != acceptsInput {
            appliedAccessibilityInput = acceptsInput
            accessibilityCustomActions = acceptsInput ? [
                UIAccessibilityCustomAction(name: String(localized: "Left click"), target: self, selector: #selector(accessibleClick)),
                UIAccessibilityCustomAction(name: String(localized: "Right click"), target: self, selector: #selector(accessibleRightClick)),
                UIAccessibilityCustomAction(name: String(localized: "Middle click"), target: self, selector: #selector(accessibleMiddleClick)),
                UIAccessibilityCustomAction(name: String(localized: "Show keyboard"), target: self, selector: #selector(accessibleKeyboard))
            ] : []
        }
        // Change-gated layout: only a real geometry/content change re-lays out.
        let viewportKey = "\(viewport.zoom):\(viewport.pan.width):\(viewport.pan.height)"
        if laidOutBounds != bounds || laidOutImageSize != imageSize
            || laidOutContentMode != canvasContentMode || laidOutViewportKey != viewportKey {
            laidOutBounds = bounds
            laidOutImageSize = imageSize
            laidOutContentMode = canvasContentMode
            laidOutViewportKey = viewportKey
            setNeedsLayout()
        }
    }

    /// Routes a frame to the zero-copy video layer or the JPEG-backed CALayer.
    ///
    /// SwiftUI runs this on every pass (cursor at 15–60 Hz, HUD stats,
    /// interaction) with the socket's *observable* frame, which is frozen at the
    /// stream's first frame. So while video is on screen this never touches
    /// `displayLayer`: the shared sink is the single video render source.
    private func render(_ frame: DesktopRenderedFrame?) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        switch frame {
        case .sampleBuffer(let sampleBuffer, let size):
            guard !videoDisplayed else { break }
            // Freshly mounted or just cleared: prefer the sink's newest frame
            // over the observable one, which may be tens of seconds old.
            if let latest = DesktopFrameSinkRegistry.shared.latestVideo {
                enqueueDirectFrame(latest.sampleBuffer, size: latest.size, sequence: latest.sequence)
                break
            }
            // No sink frame yet (DEBUG preview, or a canvas re-mounted while the
            // socket still holds a frame): first paint only, same dedup guard.
            guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
                fallthroughToImage(nil)
                break
            }
            prepareVideoRendererForEnqueue()
            let key = UnsafeMutableRawPointer(Unmanaged.passUnretained(pixelBuffer).toOpaque())
            if enqueuedBufferKey != key {
                enqueuedBufferKey = key
                enqueuedPixelBuffer = pixelBuffer
                displayLayer.sampleBufferRenderer.enqueue(sampleBuffer)
                videoEnqueueCount += 1
            }
            frameLayer.contents = nil
            displayLayer.isHidden = false
            videoDisplayed = true
            // This path owns the first paint, so it also owns the layout size
            // (configure skips its size sync once video is on screen).
            if size != imageSize, size != .zero {
                imageSize = size
                setNeedsLayout()
            }
        case .image(let image):
            flushVideoLayer()
            frameLayer.contents = image
            videoDisplayed = false
            if loupeCropFrame != nil, loupeCropFrame !== image { updateOverlays() }
        case nil:
            flushVideoLayer()
            frameLayer.contents = nil
            videoDisplayed = false
        }
        CATransaction.commit()
    }

    private func fallthroughToImage(_ image: CGImage?) {
        flushVideoLayer()
        frameLayer.contents = image
        videoDisplayed = false
    }

    /// Ensures `AVSampleBufferVideoRenderer` is healthy and ready before
    /// enqueueing a new frame. On iOS 18–27, `requiresFlushToResumeDecoding`
    /// can flip while `status` stays `.rendering`, silently freezing video
    /// until flushed; likewise, if the renderer's internal queue ever saturates
    /// (`!isReadyForMoreMediaData`), flushing drops stale queued buffers so
    /// the live frame is shown immediately.
    private func prepareVideoRendererForEnqueue() {
        let renderer = displayLayer.sampleBufferRenderer
        if renderer.status == .failed || renderer.requiresFlushToResumeDecoding {
            renderer.flush()
            onNeedsKeyframe?()
        } else if !renderer.isReadyForMoreMediaData {
            renderer.flush()
        }
    }

    /// Empties the video surface when switching to JPEG tiles, a new display or
    /// a failed layer. No-op when video was never displayed.
    private func flushVideoLayer() {
        if videoDisplayed || enqueuedBufferKey != nil {
            displayLayer.sampleBufferRenderer.flush(removingDisplayedImage: true, completionHandler: nil)
            displayLayer.isHidden = true
        }
        enqueuedBufferKey = nil
        enqueuedPixelBuffer = nil
        videoDisplayed = false
        // A flushed surface shows nothing, so the next stream may restart its
        // sequence from zero; keeping the watermark would reject every frame.
        lastEnqueuedVideoSequence = nil
    }

    /// AVFoundation does not promise to post this on the main thread, and a
    /// MainActor-isolated selector traps anywhere else. So the entry point is
    /// nonisolated and only the flush itself hops to the main actor.
    @objc nonisolated private func handleRendererRequiresFlush() {
        Task { @MainActor [weak self] in self?.flushRendererIfRequired() }
    }

    private func flushRendererIfRequired() {
        let renderer = displayLayer.sampleBufferRenderer
        if renderer.requiresFlushToResumeDecoding || renderer.status == .failed {
            renderer.flush()
            onNeedsKeyframe?()
        }
    }

    @objc private func handleForegroundReturn() {
        detail.update(nil)
        // iOS freezes the video layer while backgrounded; a flush plus a fresh
        // keyframe avoids a stale or failed layer on return.
        if videoDisplayed {
            flushVideoLayer()
            onNeedsKeyframe?()
        }
        updateDetail()
    }

    @objc private func suspendDetail() { detail.update(nil) }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateDetail()
    }

    override func detach() {
        detail.provider = nil
        detail.update(nil)
        super.detach()
    }

    private func updateDetail(newFrame: Bool = false) {
        guard detail.provider != nil, allowsNavigation, viewport.zoom > 1.001,
              window != nil, UIApplication.shared.applicationState == .active, !directFrameIsEmpty else {
            detail.update(nil)
            return
        }
        detail.update(DesktopZoomDetail(display: displayID, viewport: viewport, bounds: bounds, imageSize: imageSize),
                      newFrame: newFrame)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        var state = viewport
        state.constrain(in: bounds, imageSize: imageSize)
        viewport = state
        renderTransform()
    }
    private func renderTransform() {
        let rect = viewport.imageRect(in: bounds, imageSize: imageSize)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        frameLayer.frame = rect
        displayLayer.frame = rect
        updateDetail()
        cursorLayer.position = CGPoint(x: rect.minX + pointer.x * rect.width, y: rect.minY + pointer.y * rect.height)
        updateCursor(in: rect)
        updateOverlays()
        CATransaction.commit()
        pointerController?.updateRenderedImageSize(rect.size)
    }

    func redrawPointer(follow: Bool) {
        if follow {
            viewport.followPointer(pointer, in: bounds, imageSize: imageSize)
        }
        renderTransform()
    }

    func recoverPointer() {
        guard acceptsInput else { return }
        if position(at: CGPoint(x: bounds.midX, y: bounds.midY), clamped: false) { sendPointer() }
    }

    // MARK: - T6 loupe + T15 overlay cursor

    /// Called from `updateUIView`; re-renders both overlays against the current
    /// image rect. Pure reads of the latest sample; stale (>500 ms) hides both.
    func updateOverlays(sample: DesktopCursorTracker.Sample?,
                        sampledAt: TimeInterval?,
                        separateCursor: Bool,
                        loupeEnabled: Bool) {
        cursorSample = sample
        cursorSampledAt = sampledAt
        self.separateCursor = separateCursor
        self.loupeEnabled = loupeEnabled
        if let sample, sample.visible, let sampledAt,
           ProcessInfo.processInfo.systemUptime - sampledAt <= DesktopCursorTracker.staleAfter {
            pointerController?.align(to: CGPoint(x: sample.u, y: sample.v), for: displayID, sampledAt: sampledAt)
        }
        renderTransform()
    }

    private func updateOverlays() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        let rect = viewport.imageRect(in: bounds, imageSize: imageSize)
        guard pointerController?.prefersLocalPointer(for: displayID) != true,
              let sample = cursorSample, let sampledAt = cursorSampledAt else {
            hideLoupe()
            overlayCursorLayer.isHidden = true
            return
        }
        let now = ProcessInfo.processInfo.systemUptime
        let stale = !(now >= sampledAt) || now - sampledAt > DesktopCursorTracker.staleAfter
        let x = rect.minX + CGFloat(sample.u) * rect.width
        let y = rect.minY + CGFloat(sample.v) * rect.height
        let onScreen = rect.width > 0 && rect.height > 0 && rect.insetBy(dx: -1, dy: -1).contains(CGPoint(x: x, y: y))

        // T15: one overlay cursor only while the host captures without one.
        if separateCursor, !stale, sample.visible, onScreen, imageSize != .zero {
            overlayCursorLayer.isHidden = false
            overlayCursorLayer.path = Self.overlayCursorPath(for: sample.shape).cgPath
            overlayCursorLayer.position = CGPoint(x: x, y: y)
            // The embedded hint must not double up with the overlay.
            cursorLayer.isHidden = true
        } else {
            overlayCursorLayer.isHidden = true
            if !separateCursor { updateCursor(in: rect) }
        }

        // T6: refresh the crop only when the frame or source pixels change.
        guard loupeEnabled, !stale, sample.visible, onScreen, imageSize != .zero,
              let frame = videoDisplayed ? enqueuedPixelBuffer : frameLayer.contents as AnyObject? else {
            hideLoupe()
            return
        }
        let point = CGPoint(x: x, y: y)
        let source = DesktopShotGeometry.pixelSnapped(DesktopPointerLoupe.sourceRect(
            pointer: point, imageRect: rect, imageSize: imageSize,
            magnification: DesktopPointerLoupe.magnificationDefault
        ))
        if loupeCropFrame !== frame || loupeCropSource != source {
            // Retain the source object to prevent address reuse (including
            // recycled video buffers) from matching an older crop.
            loupeCropFrame = frame
            loupeCropSource = source
            loupeLayer.contents = currentImage.flatMap { DesktopShotCropper.crop($0, to: source) }
        }
        loupeLayer.bounds = CGRect(x: 0, y: 0, width: DesktopPointerLoupe.diameter, height: DesktopPointerLoupe.diameter)
        loupeLayer.position = DesktopPointerLoupe.clampedCenter(for: point, in: bounds)
        loupeLayer.isHidden = loupeLayer.contents == nil
    }

    private func hideLoupe() {
        loupeLayer.isHidden = true
        loupeLayer.contents = nil
        loupeCropFrame = nil
        loupeCropSource = nil
    }

    /// The composited JPEG, or a copy of the current video frame on a cache miss.
    private var currentImage: CGImage? {
        if videoDisplayed, let pixelBuffer = enqueuedPixelBuffer {
            return DesktopH264Decoder.cgImage(from: pixelBuffer)
        }
        if let contents = frameLayer.contents, CFGetTypeID(contents as CFTypeRef) == CGImage.typeID {
            return (contents as! CGImage)
        }
        return nil
    }

    private static func overlayCursorPath(for shape: SeDesktopCursorPacket.Shape) -> UIBezierPath {
        switch shape {
        case .iBeam:
            let path = UIBezierPath()
            path.move(to: CGPoint(x: 0, y: -9)); path.addLine(to: CGPoint(x: 0, y: 9))
            path.move(to: CGPoint(x: -4, y: -9)); path.addLine(to: CGPoint(x: 4, y: -9))
            path.move(to: CGPoint(x: -4, y: 9)); path.addLine(to: CGPoint(x: 4, y: 9))
            return path
        case .crosshair:
            let path = UIBezierPath()
            path.move(to: CGPoint(x: 0, y: -9)); path.addLine(to: CGPoint(x: 0, y: 9))
            path.move(to: CGPoint(x: -9, y: 0)); path.addLine(to: CGPoint(x: 9, y: 0))
            return path
        case .pointingHand, .openHand, .closedHand:
            return UIBezierPath(roundedRect: CGRect(x: -7, y: -9, width: 14, height: 18), cornerRadius: 6)
        case .resizeHorizontal:
            let path = UIBezierPath()
            path.move(to: CGPoint(x: -9, y: 0)); path.addLine(to: CGPoint(x: 9, y: 0))
            path.move(to: CGPoint(x: -9, y: 0)); path.addLine(to: CGPoint(x: -5, y: -4))
            path.move(to: CGPoint(x: -9, y: 0)); path.addLine(to: CGPoint(x: -5, y: 4))
            path.move(to: CGPoint(x: 9, y: 0)); path.addLine(to: CGPoint(x: 5, y: -4))
            path.move(to: CGPoint(x: 9, y: 0)); path.addLine(to: CGPoint(x: 5, y: 4))
            return path
        case .resizeVertical:
            let path = UIBezierPath()
            path.move(to: CGPoint(x: 0, y: -9)); path.addLine(to: CGPoint(x: 0, y: 9))
            path.move(to: CGPoint(x: 0, y: -9)); path.addLine(to: CGPoint(x: -4, y: -5))
            path.move(to: CGPoint(x: 0, y: -9)); path.addLine(to: CGPoint(x: 4, y: -5))
            path.move(to: CGPoint(x: 0, y: 9)); path.addLine(to: CGPoint(x: -4, y: 5))
            path.move(to: CGPoint(x: 0, y: 9)); path.addLine(to: CGPoint(x: 4, y: 5))
            return path
        case .arrow:
            return UIBezierPath(cgPath: arrowCursorPath())
        }
    }

    @objc private func loupeDoubleTap() {
        guard allowsNavigation else { return }
        onLoupeToggle?()
    }

    /// `cursorHidden == true`: the host does not draw a cursor, so a crisp
    /// native-style arrow is the only pointer. `cursorHidden == false`: the
    /// host already draws the OS cursor into the frame, so the local hint stays
    /// a subtle hollow ring to avoid a double-cursor overlap.
    private func updateCursor(in rect: CGRect) {
        guard acceptsInput, imageSize != .zero else {
            cursorLayer.isHidden = true
            return
        }
        cursorLayer.isHidden = false
        cursorLayer.shadowOpacity = cursorHidden || separateCursor ? 0.85 : 0
        if cursorHidden || separateCursor {
            cursorLayer.path = Self.arrowCursorPath()
            cursorLayer.fillColor = UIColor.white.cgColor
            cursorLayer.strokeColor = UIColor.black.withAlphaComponent(0.9).cgColor
            cursorLayer.lineWidth = 1
        } else {
            let size: CGFloat = 12
            cursorLayer.path = UIBezierPath(roundedRect: CGRect(x: -size / 2, y: -size / 2, width: size, height: size),
                                            cornerRadius: size / 2).cgPath
            cursorLayer.fillColor = UIColor.clear.cgColor
            cursorLayer.strokeColor = UIColor.white.withAlphaComponent(0.55).cgColor
            cursorLayer.lineWidth = 1.5
        }
    }

    /// macOS-like arrow pointer with its tip at the layer origin.
    private static func arrowCursorPath() -> CGPath {
        let width: CGFloat = UIDevice.current.userInterfaceIdiom == .pad ? 12 : 9
        let path = UIBezierPath()
        path.move(to: CGPoint(x: 0, y: 0))
        path.addLine(to: CGPoint(x: 0, y: width * 18 / 14))
        path.addLine(to: CGPoint(x: width * 4.5 / 14, y: width * 13.5 / 14))
        path.addLine(to: CGPoint(x: width * 8 / 14, y: width * 1.5))
        path.addLine(to: CGPoint(x: width * 11.5 / 14, y: width * 19.5 / 14))
        path.addLine(to: CGPoint(x: width * 8 / 14, y: width * 12 / 14))
        path.addLine(to: CGPoint(x: width, y: width * 12 / 14))
        path.close()
        return path.cgPath
    }

    override func position(at point: CGPoint, clamped: Bool) -> Bool {
        guard acceptsInput, let displayID else { return false }
        let mapped = clamped
            ? viewport.clampedNormalized(point, in: bounds, imageSize: imageSize)
            : viewport.normalized(point, in: bounds, imageSize: imageSize)
        guard let normalized = mapped else { return false }
        pointerController?.set(normalized, for: displayID)
        return true
    }

    @objc private func accessibleClick() -> Bool { click(at: nil, button: .left); return acceptsInput }
    @objc private func accessibleRightClick() -> Bool { click(at: nil, button: .right); return acceptsInput }
    @objc private func accessibleMiddleClick() -> Bool { click(at: nil, button: .middle); return acceptsInput }
    @objc private func accessibleKeyboard() -> Bool { if acceptsInput { onKeyboard?() }; return acceptsInput }

    /// Continuous 120 ms push against a monitor edge switches to the adjacent
    /// display and seeds the landing pointer there. The 600 ms cooldown inside
    /// the tracker stops two touching monitors from ping-ponging.
    override func movedPointer(_ delta: CGSize) {
        guard acceptsInput, let displayID,
              displays.count >= 2, imageSize != .zero else {
            edgeTracker.reset()
            return
        }
        let threshold: CGFloat = 0.02
        let edge: DesktopEdge?
        if pointer.x <= threshold, delta.width < 0 { edge = .left }
        else if pointer.x >= 1 - threshold, delta.width > 0 { edge = .right }
        else if pointer.y <= threshold, delta.height < 0 { edge = .top }
        else if pointer.y >= 1 - threshold, delta.height > 0 { edge = .bottom }
        else { edge = nil }
        guard let edge else {
            // Pulling away cancels the dwell but keeps the switch cooldown.
            edgeTracker.reset()
            return
        }
        guard edgeTracker.push(edge, at: CACurrentMediaTime()) else { return }
        let topology = DesktopDisplayTopology(displays: displays)
        guard let target = topology.adjacentDisplay(from: displayID, u: pointer.x, v: pointer.y,
                                                    pushingTo: edge) else { return }
        let landing = CGPoint(x: target.u, y: target.v)
        pointerController?.set(landing, for: target.id)
        // Keep the just-started cooldown; only the dwell resets.
        edgeTracker.reset()
        onAutoSwitchDisplay?(target.id, landing)
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
    }

    override func panIfZoomed(_ delta: CGSize) -> Bool {
        guard allowsNavigation, viewport.zoom > 1 || !acceptsInput else { return false }
        var state = viewport
        state.pan.width += delta.width
        state.pan.height += delta.height
        state.constrain(in: bounds, imageSize: imageSize)
        viewport = state
        renderTransform()
        return true
    }

    override func glide(_ velocity: CGSize) {
        guard inertialScrolling else { return }
        momentum.start(velocity: velocity)
        if momentum.isMoving { startMomentum() }
    }

    override func stopGlide() { stopMomentum() }

    // MARK: - Inertial scroll

    private func startMomentum() {
        guard displayLink == nil else { return }
        lastMomentumStep = 0
        let link = CADisplayLink(target: self, selector: #selector(stepMomentum(_:)))
        applyFrameRateRange(to: link)
        link.add(to: .main, forMode: .common)
        displayLink = link
    }

    /// ProMotion: let the display link run up to 120 Hz so inertial scroll steps
    /// land in step with a 120 fps video stream instead of every other frame.
    private func applyFrameRateRange(to link: CADisplayLink) {
        let maximum = max(60, preferredDisplayRate)
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: Float(maximum), preferred: Float(maximum))
    }

    private func stopMomentum() {
        displayLink?.invalidate()
        displayLink = nil
        momentum.cancel()
    }

    @objc private func stepMomentum(_ link: CADisplayLink) {
        guard acceptsInput, let displayID, momentum.isMoving else {
            stopMomentum()
            return
        }
        // First frame has no reference timestamp; skip it rather than guess.
        guard lastMomentumStep > 0 else { lastMomentumStep = link.timestamp; return }
        let dt = link.timestamp - lastMomentumStep
        lastMomentumStep = link.timestamp
        let delta = momentum.step(dt: dt)
        guard delta.width != 0 || delta.height != 0 else { return }
        onInput?(.scroll(display: displayID, dx: Double(delta.width), dy: Double(delta.height)))
    }

    override func magnify(_ factor: CGFloat, center: CGPoint, translation: CGSize) {
        guard allowsNavigation else { return }
        var state = viewport
        state.pan.width += translation.width
        state.pan.height += translation.height
        state.magnify(by: factor, around: center, in: bounds, imageSize: imageSize)
        viewport = state
        appliedZoom = state.zoom
        renderTransform()
        onZoomChanged?(state.zoom)
    }
}

/// The image and destination use the same top-left canvas coordinates as input.
/// In portrait even at 2× the whole height may be visible, unlike the width.
struct DesktopZoomDetail: Equatable {
    let display: String
    let region: CGRect
    let destination: CGRect

    init?(display: String?, viewport: DesktopLocalViewport, bounds: CGRect, imageSize: CGSize) {
        guard let display, !display.isEmpty, viewport.zoom > 1.001 else { return nil }
        let image = viewport.imageRect(in: bounds, imageSize: imageSize)
        let visible = image.intersection(bounds)
        guard !visible.isEmpty,
              let start = viewport.clampedNormalized(visible.origin, in: bounds, imageSize: imageSize),
              let end = viewport.clampedNormalized(CGPoint(x: visible.maxX, y: visible.maxY),
                                                   in: bounds, imageSize: imageSize),
              end.x > start.x, end.y > start.y else { return nil }
        self.display = display
        destination = visible
        region = CGRect(x: start.x, y: start.y, width: end.x - start.x, height: end.y - start.y)
    }

    /// Never let a bad or old host hand the render server an unbounded/lazy image.
    @concurrent
    nonisolated static func decode(_ data: Data, fitting size: CGSize) async -> CGImage? {
        guard !Task.isCancelled, data.count <= 4 * 1024 * 1024,
              data.starts(with: [0xff, 0xd8]), data.suffix(2) == Data([0xff, 0xd9]),
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              CGImageSourceGetType(source) as String? == "public.jpeg",
              CGImageSourceGetCount(source) == 1, CGImageSourceGetStatus(source) == .statusComplete,
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int, (1...2048).contains(width),
              let height = properties[kCGImagePropertyPixelHeight] as? Int, (1...2048).contains(height),
              // Allow pixel rounding of both the stream and the original crop.
              abs(CGFloat(width) * size.height / (CGFloat(height) * size.width) - 1) < 0.02,
              !Task.isCancelled else { return nil }
        let options = [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
        guard let image = CGImageSourceCreateImageAtIndex(source, 0, options),
              CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete,
              image.width == width, image.height == height else { return nil }
        return image
    }
}

/// A still detail is valid only until the next *accepted* frame or viewport
/// change. Cursor-only SwiftUI passes must neither hide it nor restart the timer.
@MainActor
final class DesktopZoomDetailOverlay {
    let layer = CALayer()
    var provider: ((String, CGRect) async throws -> Data)?
    private var target: DesktopZoomDetail?
    private var task: Task<Void, Never>?
    private var waitingUntil: ContinuousClock.Instant?
    private var nextRequest = ContinuousClock.now
    private var quietPeriod: Duration = .milliseconds(600)

    isolated deinit { task?.cancel() }

    func update(_ next: DesktopZoomDetail?, newFrame: Bool = false) {
        guard target != next || newFrame else { return }
        // A terminal caret may blink too slowly for the first debounce. Once
        // it interrupts detail, wait through a full blink before sharpening again.
        if next != target {
            quietPeriod = .milliseconds(600)
        } else if newFrame, waitingUntil == nil {
            quietPeriod = .milliseconds(1250)
        }
        target = next
        if layer.contents != nil {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            layer.contents = nil
            CATransaction.commit()
        }
        if next == nil || waitingUntil == nil {
            task?.cancel()
            task = nil
            waitingUntil = nil
        }
        guard next != nil, provider != nil else { return }
        // Keep one sleeper even at 120 fps. Motion only pushes out its deadline.
        waitingUntil = max(nextRequest, .now.advanced(by: quietPeriod))
        guard task == nil else { return }
        task = Task { [weak self] in
            while let deadline = self?.waitingUntil, deadline > .now {
                do { try await Task.sleep(until: deadline, clock: .continuous) }
                catch { return }
            }
            guard !Task.isCancelled, let target = self?.target, let provider = self?.provider else { return }
            self?.waitingUntil = nil
            let started = ContinuousClock.now
            self?.nextRequest = started.advanced(by: .seconds(2))
            HostLog.ui.debug("operation=desktop_zoom_detail stage=request")
            let data = try? await provider(target.display, target.region)
            guard !Task.isCancelled else { return }
            let image = await DesktopZoomDetail.decode(data ?? Data(), fitting: target.destination.size)
            // Cancellation also covers A → B → A, including providers that ignore cancellation.
            guard !Task.isCancelled, let self, self.target == target else { return }
            self.task = nil
            guard let image, started.duration(to: .now) < .seconds(4) else {
                // Unsupported hosts and slow links keep the live surface. Do not poll.
                self.nextRequest = .now.advanced(by: .seconds(30))
                HostLog.ui.info("operation=desktop_zoom_detail stage=video_fallback")
                return
            }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            self.layer.frame = target.destination
            self.layer.contents = image
            CATransaction.commit()
        }
    }
}
