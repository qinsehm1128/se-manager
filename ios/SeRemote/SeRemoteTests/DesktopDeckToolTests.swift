import CoreGraphics
import Foundation
import Testing
@testable import SeRemote

@MainActor
struct DesktopDeckToolTests {
    @Test func buttonsNeverShrinkAndTheEssentialOnesNeverLeave() {
        for width in stride(from: CGFloat(320), through: 1_000, by: 1) {
            for dictation in [true, false] {
                let tools = DesktopDeckTool.visible(width: width, dictation: dictation)
                let needed = CGFloat(tools.count) * DesktopDeckTool.width + DesktopDeckTool.keyboardWidth
                    + DesktopDeckTool.horizontalPadding * 2
                #expect(needed <= width, "width \(width)")
                #expect(Set(tools).isSuperset(of: [.paste, .upload, .screenshot, .more]), "width \(width)")
            }
        }
    }

    @Test func aNarrowPhoneFoldsOnlyWhatDoesNotFit() {
        #expect(DesktopDeckTool.visible(width: 390, dictation: false) == DesktopDeckTool.allCases.filter { $0 != .dictation })
        #expect(DesktopDeckTool.visible(width: 390, dictation: true) == DesktopDeckTool.allCases.filter { $0 != .trackpad })
        #expect(DesktopDeckTool.visible(width: 700, dictation: true) == DesktopDeckTool.allCases)
        #expect(DesktopDeckTool.visible(width: .nan, dictation: true) == [.paste, .upload, .screenshot, .more])
    }

    @Test func controlAndClipboardSyncAreOnUntilTurnedOff() throws {
        let suite = "desktop-deck-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let preferences = RemoteControlPreferences(defaults: defaults)
        #expect(preferences.startInControl)
        #expect(preferences.clipboardSync)
        preferences.startInControl = false
        preferences.clipboardSync = false
        #expect(!RemoteControlPreferences(defaults: defaults).startInControl)
        #expect(!RemoteControlPreferences.syncsClipboard(defaults))
    }
}
