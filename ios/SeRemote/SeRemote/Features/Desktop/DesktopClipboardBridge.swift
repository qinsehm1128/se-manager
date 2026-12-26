import UIKit

/// The phone clipboard as a desktop session sees it. Looking at the count or
/// the kind of content never asks the user; reading the content may.
@MainActor
protocol DesktopPasteboard: AnyObject {
    var changeCount: Int { get }
    var hasStrings: Bool { get }
    var hasImages: Bool { get }
    var string: String? { get set }
    var image: UIImage? { get set }
}

extension UIPasteboard: DesktopPasteboard {}

/// Reads the phone clipboard at most once per copy, and never reports text the
/// Mac just put there, so the two clipboards cannot bounce content.
@MainActor
final class DesktopClipboardBridge {
    enum Content {
        case text(String)
        case image(UIImage)
    }

    /// Host limits; larger content is refused there.
    nonisolated static let maxTextBytes = 256 * 1024
    nonisolated static let maxImageBytes = 8 * 1024 * 1024

    private let pasteboard: any DesktopPasteboard
    private var seenCount: Int?
    /// Asking twice for one copy could show the system's paste prompt twice.
    private var kept: (count: Int, content: Content)?

    init(pasteboard: any DesktopPasteboard = UIPasteboard.general) {
        self.pasteboard = pasteboard
    }

    /// Content copied since the last look. The first look only remembers what
    /// is there: opening a session must not replace the Mac's clipboard.
    func takeChange() -> Content? {
        let count = pasteboard.changeCount
        let previous = seenCount
        seenCount = count
        guard let previous, previous != count else { return nil }
        return read(count)
    }

    /// Whatever is on the clipboard now, for an explicit request.
    func takeCurrent() -> Content? {
        let count = pasteboard.changeCount
        seenCount = count
        return read(count)
    }

    func write(_ text: String) {
        pasteboard.string = text
        let count = pasteboard.changeCount
        seenCount = count
        kept = (count, .text(text))
    }

    private func read(_ count: Int) -> Content? {
        if let kept, kept.count == count { return kept.content }
        kept = nil
        if pasteboard.hasStrings, let text = pasteboard.string, !text.isEmpty {
            kept = (count, .text(text))
        } else if pasteboard.hasImages, let image = pasteboard.image {
            kept = (count, .image(image))
        }
        return kept?.content
    }

    /// PNG within the host limit, scaled down only as far as needed. Drawing
    /// also applies the photo's orientation, which PNG cannot carry.
    @concurrent
    nonisolated static func png(from image: UIImage, limit: Int = maxImageBytes) async -> Data? {
        let width = image.size.width * image.scale
        let height = image.size.height * image.scale
        guard width >= 1, height >= 1 else { return nil }
        for side in [4_096, 2_560, 1_280, 640] as [CGFloat] {
            let ratio = min(1, side / max(width, height))
            let size = CGSize(width: max(1, (width * ratio).rounded()), height: max(1, (height * ratio).rounded()))
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            format.preferredRange = .standard
            let data = UIGraphicsImageRenderer(size: size, format: format).pngData { _ in
                image.draw(in: CGRect(origin: .zero, size: size))
            }
            if data.count <= limit { return data }
        }
        return nil
    }
}
