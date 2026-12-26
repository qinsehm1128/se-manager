import AVFoundation
import Foundation
import Speech
import SwiftUI

/// On-device dictation (T7). Uses `SFSpeechRecognizer` with
/// `requiresOnDeviceRecognition = true` so audio never leaves the device for
/// recognition; the microphone and speech permissions are requested as two
/// separate prompts in the order the user expects (microphone first, since it
/// is the one that explains the feature). The final text is only ever sent
/// after the user confirms it; the host receives `dictation_text` through the
/// capability gate and never a Return key.
@MainActor
@Observable
final class DesktopDictationController {
    nonisolated enum Phase: Equatable, Sendable {
        case idle
        case requestingPermission
        case listening
        /// Recognition finished; the user reviews `transcript` before sending.
        case reviewing
        case denied(microphone: Bool, speech: Bool)
        case unavailable(String)
    }

    private(set) var phase: Phase = .idle
    private(set) var transcript = ""
    /// Latest audio level 0...1 for the waveform, nil when not listening.
    private(set) var level: Float?
    /// Stable refusal code from the host when the send was rejected.
    private(set) var lastSendCode: String?

    @ObservationIgnored private var recognizer: SFSpeechRecognizer?
    @ObservationIgnored private var task: SFSpeechRecognitionTask?
    @ObservationIgnored private var audioEngine = AVAudioEngine()
    @ObservationIgnored private let speechAuth = DesktopSpeechAuthorizer()
    @ObservationIgnored private var tapInstalled = false
    @ObservationIgnored private var sessionConfigured = false
    /// Advances on every start and cancel, so a permission reply or recognizer
    /// callback from an earlier attempt cannot touch the current one.
    @ObservationIgnored private var attempt = 0

    /// Whether on-device recognition exists for the current locale at all.
    var isSupported: Bool {
        guard let recognizer = SFSpeechRecognizer() else { return false }
        return recognizer.isAvailable
    }

    func start() async {
        guard phase != .listening, phase != .requestingPermission else { return }
        attempt += 1
        let current = attempt
        lastSendCode = nil
        transcript = ""
        phase = .requestingPermission
        // Separate prompts: microphone first, then speech. Each is its own
        // system dialog so a denial names the right setting to fix.
        let microphone = await AVAudioApplication.requestRecordPermission()
        guard attempt == current else { return }
        guard microphone else {
            phase = .denied(microphone: false, speech: speechAuth.current == .authorized)
            return
        }
        let speech = await speechAuth.request()
        guard attempt == current else { return }
        guard speech else {
            phase = .denied(microphone: true, speech: false)
            return
        }
        guard let recognizer = SFSpeechRecognizer(), recognizer.isAvailable,
              recognizer.supportsOnDeviceRecognition else {
            phase = .unavailable(String(localized: "On-device speech recognition is unavailable for this language."))
            return
        }
        self.recognizer = recognizer
        do {
            try startListening(recognizer: recognizer, attempt: current)
            phase = .listening
        } catch {
            HostLog.ui.error("operation=desktop_dictation_start stable_code=CAPTURE_FAILED")
            endCapture()
            phase = .unavailable(String(localized: "Could not start the microphone."))
        }
    }

    func stop() {
        endCapture()
        if phase == .listening {
            phase = transcript.isEmpty ? .idle : .reviewing
        }
    }

    private func endCapture() {
        task?.finish()
        task = nil
        if tapInstalled {
            audioEngine.inputNode.removeTap(onBus: 0)
            tapInstalled = false
        }
        if audioEngine.isRunning { audioEngine.stop() }
        level = nil
        guard sessionConfigured else { return }
        sessionConfigured = false
        do {
            // Hand the session back to desktop audio playback.
            try AVAudioSession.sharedInstance().setCategory(.playback, mode: .default, options: [.mixWithOthers])
        } catch {
            HostLog.ui.error("operation=desktop_dictation_stop stable_code=SESSION_RESTORE_FAILED")
        }
    }

    /// The user confirmed the text: hand it to the caller's gated sender.
    /// Returns false (and records the host's code) when the host refused.
    @discardableResult
    func send(using sender: (String) -> Bool) -> Bool {
        let text = transcript.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return false }
        let sent = sender(text)
        if sent {
            transcript = ""
            phase = .idle
            lastSendCode = nil
        } else {
            lastSendCode = "INVALID_REQUEST"
        }
        return sent
    }

    func cancel() {
        attempt += 1
        stop()
        transcript = ""
        phase = .idle
    }

    func dismissError() { phase = .idle }

    private func startListening(recognizer: SFSpeechRecognizer, attempt: Int) throws {
        // Desktop audio leaves the session in `.playback`, which has no input
        // route; installing a tap then raises an Objective-C exception. The
        // engine is rebuilt so its input node reads the new route's format.
        let session = AVAudioSession.sharedInstance()
        sessionConfigured = true
        try session.setCategory(.playAndRecord, mode: .default, options: [.mixWithOthers, .defaultToSpeaker])
        try session.setActive(true)
        audioEngine = AVAudioEngine()
        guard let input = inputNode else { throw DesktopDictationError.noInput }
        let format = input.outputFormat(forBus: 0)
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.requiresOnDeviceRecognition = true
        request.taskHint = .dictation
        if #available(iOS 16, *) { request.addsPunctuation = true }
        task = recognizer.recognitionTask(with: request, resultHandler: Self.recognitionHandler { [weak self] text, finished in
            guard let self, self.attempt == attempt else { return }
            if let text { self.transcript = text }
            if finished { self.stop() }
        })
        // One tap feeds both the recognizer and the level meter.
        input.installTap(onBus: 0, bufferSize: 1_024, format: format, block: Self.tapHandler(request: request) { [weak self] level in
            guard let self, self.attempt == attempt, self.tapInstalled else { return }
            self.level = level
        })
        tapInstalled = true
        audioEngine.prepare()
        try audioEngine.start()
    }

    // Speech and AVFAudio call these blocks on their own queues. A closure
    // written inside a main-actor method inherits that isolation and traps on
    // the first call, so both are built in a nonisolated context.

    nonisolated static func recognitionHandler(
        onUpdate: @escaping @MainActor @Sendable (String?, Bool) -> Void
    ) -> @Sendable (SFSpeechRecognitionResult?, (any Error)?) -> Void {
        { result, error in
            let text = result?.bestTranscription.formattedString
            let finished = result?.isFinal == true || error != nil
            Task { @MainActor in onUpdate(text, finished) }
        }
    }

    nonisolated static func tapHandler(
        request: SFSpeechAudioBufferRecognitionRequest,
        onLevel: @escaping @MainActor @Sendable (Float?) -> Void
    ) -> @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void {
        // Only the tap appends to the request once recognition has started.
        nonisolated(unsafe) let request = request
        return { buffer, _ in
            request.append(buffer)
            let level = rootMeanSquare(buffer)
            Task { @MainActor in onLevel(level) }
        }
    }

    private var inputNode: AVAudioInputNode? {
        let node = audioEngine.inputNode
        return node.inputFormat(forBus: 0).sampleRate > 0 ? node : nil
    }

    nonisolated private static func rootMeanSquare(_ buffer: AVAudioPCMBuffer) -> Float? {
        guard let channel = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return nil }
        var sum: Float = 0
        for i in 0..<Int(buffer.frameLength) { sum += channel[i] * channel[i] }
        let rms = (sum / Float(buffer.frameLength)).squareRoot()
        return min(1, max(0, rms * 4))
    }
}

nonisolated enum DesktopDictationError: Error { case noInput }

/// Speech permission as an async value so the two prompts stay sequential.
nonisolated private final class DesktopSpeechAuthorizer: @unchecked Sendable {
    private let lock = NSLock()
    private var status: SFSpeechRecognizerAuthorizationStatus = .notDetermined

    init() {
        lock.withLock { status = SFSpeechRecognizer.authorizationStatus() }
    }

    var current: SFSpeechRecognizerAuthorizationStatus { lock.withLock { status } }

    func request() async -> Bool {
        await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
            SFSpeechRecognizer.requestAuthorization { @Sendable [weak self] granted in
                self?.lock.withLock { self?.status = granted }
                continuation.resume(returning: granted == .authorized)
            }
        }
    }
}

// MARK: - Listening view (prototype 01 trackpad well overlay)

/// Waveform + status copy while the recognizer listens. Pure presentation of
/// `DesktopDictationController.phase/level/transcript`.
struct DesktopDictationListeningView: View {
    @Bindable var controller: DesktopDictationController
    let enabled: Bool

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var bars: [CGFloat] = [8, 16, 22, 12, 18]

    var body: some View {
        VStack(spacing: 14) {
            HStack(spacing: 3) {
                ForEach(Array(bars.enumerated()), id: \.offset) { index, height in
                    Capsule()
                        .fill(enabled ? palette.ink : palette.inkTertiary)
                        .frame(width: 3, height: height)
                        .scaleEffect(y: 0.45 + 0.55 * barScale(index), anchor: .center)
                        .animation(reduceMotion ? nil : .easeInOut(duration: 0.45).repeatForever(autoreverses: true).delay(Double(index) * 0.08),
                                   value: controller.level)
                }
            }
            .frame(height: 22)
            .accessibilityHidden(true)
            Text(controller.phase == .requestingPermission
                 ? String(localized: "请求麦克风与语音权限…")
                 : String(localized: "听写到 Mac 的输入框"))
                .font(SeNocturneType.font(13))
                .foregroundStyle(palette.inkSecondary)
            if !controller.transcript.isEmpty {
                ScrollView {
                    Text(controller.transcript)
                        .font(SeNocturneType.font(14))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                        .background(theme.insetFill, in: RoundedRectangle(cornerRadius: SeNocturneRadius.control))
                }
                .frame(maxHeight: 140)
            }
            Button {
                controller.stop()
            } label: {
                Label(String(localized: "停止"), systemImage: "stop.circle")
                    .frame(minHeight: SeSpace.hitTarget)
            }
            .buttonStyle(.bordered)
            .disabled(controller.phase != .listening)
            .accessibilityIdentifier("desktop.dictation.stop")
            Spacer(minLength: 0)
        }
    }

    private func barScale(_ index: Int) -> CGFloat {
        guard controller.phase == .listening, let level = controller.level else { return 0.3 }
        let base = Double(index + 1) / Double(bars.count + 1)
        return CGFloat(min(1, max(0.1, Double(level) * (0.6 + base))))
    }
}
