import AVFoundation
import Foundation
import Speech
import Testing
@testable import SeRemote

/// The system calls the dictation blocks on its own queues. A block that
/// inherits the main actor traps there and takes the whole app down.
struct DesktopDictationTests {
    @Test func audioTapRunsOffTheMainThread() async throws {
        let format = try #require(AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1))
        let buffer = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 256))
        buffer.frameLength = 256
        let samples = try #require(buffer.floatChannelData?[0])
        for index in 0..<256 { samples[index] = 0.125 }
        nonisolated(unsafe) let input = buffer

        let level = await withCheckedContinuation { (continuation: CheckedContinuation<Float?, Never>) in
            let handler = DesktopDictationController.tapHandler(request: SFSpeechAudioBufferRecognitionRequest()) {
                continuation.resume(returning: $0)
            }
            DispatchQueue.global().async { handler(input, AVAudioTime(hostTime: 0)) }
        }

        #expect(level == 0.5)
    }

    @Test func recognitionErrorOffTheMainThreadFinishesTheAttempt() async {
        let update = await withCheckedContinuation { (continuation: CheckedContinuation<(String?, Bool), Never>) in
            let handler = DesktopDictationController.recognitionHandler { text, finished in
                continuation.resume(returning: (text, finished))
            }
            DispatchQueue.global().async { handler(nil, CancellationError()) }
        }

        #expect(update.0 == nil)
        #expect(update.1)
    }

    @Test @MainActor func cancelWithoutCaptureStaysIdle() {
        let controller = DesktopDictationController()
        controller.cancel()
        controller.cancel()
        #expect(controller.phase == .idle)
        #expect(controller.level == nil)
    }
}
