import Foundation
import Testing
@testable import SeRemote

struct DesktopLiveQualityTests {
    @Test func clarityV1LadderMatchesThePublishedIosTiers() {
        let expected: [(DesktopLiveQualityPreset, Int, Int, Int)] = [
            (.smooth, 1920, 5_000, 60),
            (.balanced, 2560, 10_000, 60),
            (.hd, 3456, 18_000, 60),
            (.original, 3840, 28_000, 60),
        ]
        for (preset, width, bitrate, fps) in expected {
            let target = preset.target(highFrameRateSupported: false)
            #expect(target.maxWidth == width)
            #expect(target.bitrateKbps == bitrate)
            #expect(target.fps == fps)
        }
        #expect(DesktopLiveQualityPreset.original.target(highFrameRateSupported: true, requestedFPS: 120).fps == 120)
        #expect(DesktopLiveQualityPreset.original.target(highFrameRateSupported: true, requestedFPS: 60).fps == 60)
        #expect(DesktopLiveQualityPreset.original120.fps(highFrameRateSupported: true) == 120)
        #expect(DesktopLiveQualityPreset.original120.fps(highFrameRateSupported: false) == 60)
        for preset in DesktopLiveQualityPreset.allCases {
            #expect(preset.target(highFrameRateSupported: false).fps == 60)
        }
    }

    @Test func clarityStartNeverEchoesClarityV1AsStartFeature() {
        let message = DesktopStartRequest.clarityMessage(
            display: "display-1", codecs: ["h264"], h264Available: true,
            preset: .balanced, fps: 60)
        #expect(message["type"] as? String == "start")
        #expect(message["maxWidth"] as? Int == 2560)
        #expect(message["bitrate"] as? Int == 10_000)
        #expect(message["fps"] as? Int == 60)
        #expect(Set(message["features"] as? [String] ?? []) == ["ltr", "delayAbr"])
        #expect(!(message["features"] as? [String] ?? []).contains("clarityV1"))
        #expect(JSONSerialization.isValidJSONObject(message))

        let jpeg = DesktopStartRequest.clarityMessage(
            display: "display-1", codecs: ["jpeg"], h264Available: false,
            preset: .original120, fps: 120)
        #expect(jpeg["fps"] as? Int == DesktopStartRequest.legacyFPS)
        #expect(jpeg["bitrate"] == nil)
        #expect(Set(jpeg["features"] as? [String] ?? []) == ["ltr", "delayAbr"])
    }

    @Test func everyLivePresetHasMatchingStartAndReconfigureFields() {
        for preset in DesktopLiveQualityPreset.allCases {
            let fps = preset == .original120 ? 120 : 60
            let start = DesktopStartRequest.clarityMessage(
                display: "display-1", codecs: ["h264"], h264Available: true,
                preset: preset, fps: fps)
            #expect(start["fps"] as? Int == fps)
            #expect(start["maxWidth"] as? Int == preset.maxWidth)
            #expect(start["bitrate"] as? Int == preset.bitrateKbps)
            #expect(start["features"] as? [String] == ["ltr", "delayAbr"])
            let reconfigure = preset.reconfigureMessage(fps: fps)
            #expect(reconfigure["fps"] as? Int == fps)
            #expect(reconfigure["maxWidth"] as? Int == preset.maxWidth)
            #expect(reconfigure["bitrate"] as? Int == preset.bitrateKbps)
        }
        #expect(DesktopQualityPreset.stored("original120") == .original)
    }
    @Test func metaConfirmationIsSeparateFromMeasuredFrameAndThroughput() {
        let confirmation = DesktopStreamQualityConfirmation(object: [
            "fps": 60, "maxWidth": 2560, "bitrate": 10_000
        ])
        #expect(confirmation?.fps == 60)
        #expect(confirmation?.maxWidth == 2560)
        #expect(confirmation?.bitrateKbps == 10_000)
    }
}
