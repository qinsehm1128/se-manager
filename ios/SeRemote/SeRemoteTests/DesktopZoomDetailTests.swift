import CoreGraphics
import Foundation
import ImageIO
import QuartzCore
import Testing
@testable import SeRemote

@Suite("Desktop zoom detail")
@MainActor
struct DesktopZoomDetailTests {
    private let portrait = CGRect(x: 0, y: 0, width: 1488, height: 2266)
    private let wide = CGSize(width: 1920, height: 1080)

    @Test func portraitTwoTimesExcludesLetterboxWithoutCroppingHeight() throws {
        let viewport = DesktopLocalViewport(zoom: 2)
        let detail = try #require(DesktopZoomDetail(display: "main", viewport: viewport, bounds: portrait, imageSize: wide))
        #expect(detail.region == CGRect(x: 0.25, y: 0, width: 0.5, height: 1))
        #expect(detail.destination == CGRect(x: 0, y: 296, width: 1488, height: 1674))
        #expect(viewport.normalized(detail.destination.origin, in: portrait, imageSize: wide) == detail.region.origin)
        #expect(viewport.normalized(.zero, in: portrait, imageSize: wide) == nil)
        let retina = DesktopZoomDetail(display: "main", viewport: viewport, bounds: portrait,
                                       imageSize: CGSize(width: 3840, height: 2160))
        #expect(retina == detail)
    }

    @Test func fillAndPanKeepTopLeftCoordinatesAndNonzeroBoundsOrigin() throws {
        let bounds = CGRect(x: 13, y: 21, width: 400, height: 400)
        var viewport = DesktopLocalViewport(contentMode: .fill, zoom: 2, pan: CGSize(width: -1000, height: 1000))
        let size = CGSize(width: 800, height: 400)
        viewport.constrain(in: bounds, imageSize: size)
        let detail = try #require(DesktopZoomDetail(display: "other", viewport: viewport, bounds: bounds, imageSize: size))
        #expect(detail.region == CGRect(x: 0.75, y: 0, width: 0.25, height: 0.5))
        #expect(detail.destination == bounds)
        viewport.pan.height = -200
        let bottom = try #require(DesktopZoomDetail(display: "other", viewport: viewport, bounds: bounds, imageSize: size))
        #expect(bottom.region == CGRect(x: 0.75, y: 0.5, width: 0.25, height: 0.5))
    }

    @Test func noDetailAtFitOrWithoutVisibleContent() {
        let zoomed = DesktopLocalViewport(zoom: 2)
        #expect(DesktopZoomDetail(display: "a", viewport: .init(), bounds: portrait, imageSize: wide) == nil)
        #expect(DesktopZoomDetail(display: nil, viewport: zoomed, bounds: portrait, imageSize: wide) == nil)
        #expect(DesktopZoomDetail(display: "a", viewport: zoomed, bounds: .zero, imageSize: wide) == nil)
        #expect(DesktopZoomDetail(display: "a", viewport: zoomed, bounds: portrait, imageSize: .zero) == nil)
    }

    @Test func queryUsesFixedDecimalsAndRoundsAtTheRightEdge() throws {
        let region = CGRect(x: 0.6666666, y: 0, width: 0.3333334, height: 1)
        let query = try HostHTTP.desktopDetailQuery(display: "A&B", region: region)
        #expect(query == ["display": "A&B", "format": "detail", "x": "0.666667", "y": "0.000000",
                          "w": "0.333333", "h": "1.000000"])
        for invalid in [CGRect.zero, CGRect(x: 0.9, y: 0, width: 0.2, height: 1),
                        CGRect(x: 0.5, y: 0, width: -0.1, height: 1), CGRect(x: CGFloat.nan, y: 0, width: 1, height: 1)] {
            #expect(throws: URLError.self) { try HostHTTP.desktopDetailQuery(display: "main", region: invalid) }
        }
    }

    private func jpeg(width: Int = 64, height: Int = 64) throws -> Data {
        let context = try #require(CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                            bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
                                            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        let image = try #require(context.makeImage())
        let data = NSMutableData()
        let destination = try #require(CGImageDestinationCreateWithData(data, "public.jpeg" as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, nil)
        try #require(CGImageDestinationFinalize(destination))
        return data as Data
    }

    @Test func decoderRejectsOversizeTruncatedOrWrongShapeImages() async throws {
        let bytes = try jpeg()
        let size = CGSize(width: 100, height: 100)
        let image = await DesktopZoomDetail.decode(bytes, fitting: size)
        #expect(image?.width == 64)
        let huge = try jpeg(width: 2049, height: 2049)
        let oversized = Data(bytes.dropLast(2)) + Data(count: 4 * 1024 * 1024) + Data([0xff, 0xd9])
        for corrupt in [Data(bytes.dropLast()), huge, oversized] {
            let result = await DesktopZoomDetail.decode(corrupt, fitting: size)
            #expect(result == nil)
        }
        let wrongShape = await DesktopZoomDetail.decode(bytes, fitting: wide)
        #expect(wrongShape == nil)
    }

    @Test func motionDebouncesWhileCursorUpdatesPreserveOneDetailUntilNextFrame() async throws {
        let bounds = CGRect(x: 0, y: 0, width: 320, height: 320)
        let target = try #require(DesktopZoomDetail(display: "a", viewport: .init(zoom: 2),
                                                   bounds: bounds, imageSize: bounds.size))
        let overlay = DesktopZoomDetailOverlay()
        let bytes = try jpeg()
        var requests = 0
        overlay.provider = { display, region in
            requests += 1
            #expect(display == "a")
            #expect(region == target.region)
            return bytes
        }
        for _ in 0..<4 {
            overlay.update(target, newFrame: true)
            try await Task.sleep(for: .milliseconds(180))
        }
        #expect(requests == 0)
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while overlay.layer.contents == nil, ContinuousClock.now < deadline {
            overlay.update(target)
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(requests == 1)
        overlay.update(target)
        #expect(overlay.layer.contents != nil)
        #expect(overlay.layer.frame == bounds)
        overlay.update(target, newFrame: true)
        #expect(overlay.layer.contents == nil)
        try await Task.sleep(for: .milliseconds(700))
        #expect(requests == 1)
        overlay.update(nil)
    }

    @Test func supersededProviderCannotPaintAfterReturningToSameViewport() async throws {
        let bounds = CGRect(x: 0, y: 0, width: 320, height: 320)
        let target = try #require(DesktopZoomDetail(display: "a", viewport: .init(zoom: 2),
                                                   bounds: bounds, imageSize: bounds.size))
        let bytes = try jpeg()
        let overlay = DesktopZoomDetailOverlay()
        var cancelled = false
        overlay.provider = { [weak overlay] _, _ in
            overlay?.update(nil)
            overlay?.update(target)
            cancelled = Task.isCancelled
            return bytes
        }
        overlay.update(target)
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while !cancelled, ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(20)) }
        #expect(cancelled)
        try await Task.sleep(for: .milliseconds(100))
        #expect(overlay.layer.contents == nil)
        overlay.update(nil)
    }
}
