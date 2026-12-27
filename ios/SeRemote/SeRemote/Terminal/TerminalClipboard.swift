import Foundation
import Observation
import UIKit

/// Puts text copied in a terminal on the phone clipboard. One copy often
/// arrives twice, once from the Mac clipboard and once as an OSC 52 sequence.
@MainActor
@Observable
final class TerminalClipboard {
    /// Copies that reached the phone clipboard.
    private(set) var copies = 0

    @ObservationIgnored private let pasteboard: any DesktopPasteboard
    @ObservationIgnored private var written: (count: Int, text: String)?

    init(pasteboard: any DesktopPasteboard = UIPasteboard.general) {
        self.pasteboard = pasteboard
    }

    func receive(_ text: String) {
        guard !text.isEmpty else { return }
        if let written, written.count == pasteboard.changeCount, written.text == text { return }
        pasteboard.string = text
        written = (pasteboard.changeCount, text)
        copies &+= 1
        HostLog.session.info("Terminal copy placed on the phone clipboard")
    }
}
