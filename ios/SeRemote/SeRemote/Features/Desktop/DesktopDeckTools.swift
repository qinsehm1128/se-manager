import CoreGraphics

/// Buttons of the input deck next to the keyboard button, in display order.
/// What does not fit moves into More instead of shrinking below 44 pt.
nonisolated enum DesktopDeckTool: String, CaseIterable, Identifiable, Sendable {
    case globe, paste, upload, screenshot, systemKeys, dictation, trackpad, more

    var id: String { rawValue }

    static let width: CGFloat = 44
    static let keyboardWidth: CGFloat = 60
    static let horizontalPadding: CGFloat = 10
    /// First to leave the bar when it is too narrow.
    static let foldOrder: [DesktopDeckTool] = [.trackpad, .dictation, .globe, .systemKeys]

    static func visible(width: CGFloat, dictation: Bool) -> [DesktopDeckTool] {
        var tools = allCases.filter { $0 != .dictation || dictation }
        let room = width.isFinite ? max(0, width - horizontalPadding * 2 - keyboardWidth) : 0
        for tool in foldOrder where CGFloat(tools.count) * Self.width > room {
            tools.removeAll { $0 == tool }
        }
        return tools
    }
}
