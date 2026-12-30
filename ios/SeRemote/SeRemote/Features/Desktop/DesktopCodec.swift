import Foundation

/// Wire codec negotiated in `start` and reported back in `meta`.
/// Unknown or absent values keep the legacy JPEG stream alive.
nonisolated enum DesktopCodec: String, Sendable, Equatable {
    case jpeg
    case h264
    case hevc

    init(wire: String?) {
        switch wire {
        case DesktopCodec.hevc.rawValue: self = .hevc
        case DesktopCodec.h264.rawValue: self = .h264
        default: self = .jpeg
        }
    }

    /// Telemetry label. Every codec must map to its own name: a binary
    /// `h264 ? "H.264" : "JPEG"` mislabeled HEVC streams as JPEG.
    var displayName: String {
        switch self {
        case .jpeg: "JPEG"
        case .h264: "H.264"
        case .hevc: "HEVC"
        }
    }
}

/// `meta.codec` and `meta.cursorHidden` are optional for old hosts; missing
/// codec means JPEG and a missing cursorHidden means the host draws its own
/// cursor into the captured frames.
nonisolated struct DesktopStreamMeta: Decodable, Sendable, Equatable {
    let codec: DesktopCodec
    let cursorHidden: Bool?
    /// Host capabilities this phone may use, already intersected with what the
    /// phone declared in `start`. Missing on old hosts: nothing new is allowed.
    let features: Set<DesktopStreamFeature>

    private enum CodingKeys: String, CodingKey { case codec, cursorHidden, features }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        codec = DesktopCodec(wire: try container.decodeIfPresent(String.self, forKey: .codec))
        cursorHidden = try container.decodeIfPresent(Bool.self, forKey: .cursorHidden)
        features = Set((try container.decodeIfPresent([String].self, forKey: .features))?
            .compactMap(DesktopStreamFeature.init(wire:)) ?? [])
    }
}

/// Optional stream behaviours negotiated through `start.features` (phone ->
/// host) and `meta.features` (host -> phone). Unknown names are ignored so a
/// newer peer cannot make this client send fields the host would reject.
nonisolated enum DesktopStreamFeature: String, Sendable, Hashable {
    /// Long-term-reference repair: `recover` requests, `ltr` tokens and
    /// `ltrAcks` instead of a full IDR after a gap.
    case ltr
    /// Delay-driven bitrate: `queueMs` / `trendMs` in every stats report.
    case delayAbr

    init?(wire: String) {
        guard let feature = DesktopStreamFeature(rawValue: wire) else { return nil }
        self = feature
    }

    /// Wire names of a `meta.features` array, dropping anything unknown.
    static func set(wire names: Any?) -> Set<DesktopStreamFeature> {
        guard let names = names as? [String] else { return [] }
        return Set(names.compactMap { DesktopStreamFeature(rawValue: $0) })
    }
}

/// Builds the frozen `start` request. Codec fields only appear when the host
/// advertises the codec *and* this device can decode it; old hosts deny
/// unknown keys. HEVC wins over H.264: it halves the bitrate at equal quality.
nonisolated enum DesktopStartRequest {
    static let h264FPS = DesktopQualityPreset.balanced.fps
    static let h264Bitrate = DesktopQualityPreset.balanced.bitrateKbps
    static let legacyFPS = 3
    static let defaultMaxWidth = DesktopQualityPreset.balanced.maxWidth
    static let defaultQuality = DesktopQualityPreset.balanced.quality
    /// Everything this build can do. Sent only once the host is known to parse
    /// `start.features` (see `DesktopSocket.startStream`): the current host
    /// rejects unknown `start` keys and would never start the stream.
    static let supportedFeatures: [DesktopStreamFeature] = [.ltr, .delayAbr]

    static func message(display: String, codecs: [String], h264Available: Bool,
                        hevcAvailable: Bool = false,
                        maxWidth: Int = defaultMaxWidth, quality: Int = defaultQuality,
                        preset: DesktopQualityPreset = .balanced,
                        declaresFeatures: Bool = false) -> [String: Any] {
        let negotiated: DesktopCodec?
        if codecs.contains(DesktopCodec.hevc.rawValue), hevcAvailable {
            negotiated = .hevc
        } else if codecs.contains(DesktopCodec.h264.rawValue), h264Available {
            negotiated = .h264
        } else {
            negotiated = nil
        }
        var message: [String: Any]
        if let negotiated {
            message = [
                "type": "start", "display": display, "fps": preset.fps,
                "maxWidth": maxWidth, "quality": quality,
                "codec": negotiated.rawValue, "bitrate": preset.bitrateKbps,
            ]
        } else {
            message = [
                "type": "start", "display": display, "fps": legacyFPS,
                "maxWidth": maxWidth, "quality": quality,
            ]
        }
        if declaresFeatures { message["features"] = supportedFeatures.map(\.rawValue) }
        return message
    }

    /// Builds the clarityV1 request. `clarityV1` is advertised in `info` only;
    /// it is never copied into `start.features`.
    static func clarityMessage(display: String, codecs: [String], h264Available: Bool,
                               hevcAvailable: Bool = false, preset: DesktopLiveQualityPreset,
                               fps: Int) -> [String: Any] {
        var message = message(display: display, codecs: codecs, h264Available: h264Available,
                              hevcAvailable: hevcAvailable, maxWidth: preset.maxWidth,
                              quality: preset.quality, preset: .balanced, declaresFeatures: true)
        // Preserve JPEG's legacy 3 fps. Only video requests override the
        // frozen balanced video fields with the clarityV1 tier.
        if message["codec"] != nil {
            message["fps"] = fps
            message["bitrate"] = preset.bitrateKbps
        }
        return message
    }
}

/// Four user-facing quality tiers. The host clamps each field per codec, so the
/// JPEG path stays valid even when a preset targets H.264 bitrates.
nonisolated enum DesktopQualityPreset: String, CaseIterable, Identifiable, Sendable {
    case smooth
    case balanced
    case hd
    case original

    var id: String { rawValue }

    /// Persisted via `@AppStorage("se.desktop.qualityPreset")`; unknown values fall back to `.balanced`.
    static let storageKey = "se.desktop.qualityPreset"

    static func stored(_ raw: String?) -> DesktopQualityPreset {
        if raw == "original120" { return .original }
        return raw.flatMap(DesktopQualityPreset.init(rawValue:)) ?? .balanced
    }

    var fps: Int {
        switch self {
        case .smooth: 60
        case .balanced: 60
        case .hd: 60
        case .original: 120
        }
    }

    /// Whether this tier asks the host for more than 60 fps. The host clamps to
    /// its own `MAX_FPS`, so a 120 request is only meaningful when both sides
    /// agree (the ProMotion range on the canvas then tracks up to 120 Hz).
    var isHighFrameRate: Bool { fps > 60 }
    /// Preferred display-link ceiling for this tier, used for the canvas'
    /// `CADisplayLink` frame-rate range (ProMotion 120 Hz on `.original`).
    var preferredDisplayRate: Int { fps >= 120 ? 120 : 60 }

    var maxWidth: Int {
        switch self {
        case .smooth: 1280
        case .balanced: 1920
        case .hd: 2560
        case .original: 3840
        }
    }

    var bitrateKbps: Int {
        switch self {
        case .smooth: 2000
        case .balanced: 5000
        case .hd: 10000
        case .original: 18000
        }
    }

    var quality: Int {
        switch self {
        case .smooth: 65
        case .balanced: 80
        case .hd: 88
        case .original: 95
        }
    }

    /// Short localized label for the compact picker (流畅 / 均衡 / 高清 / 原画).
    var title: String {
        switch self {
        case .smooth: String(localized: "流畅")
        case .balanced: String(localized: "均衡")
        case .hd: String(localized: "高清")
        case .original: String(localized: "原画")
        }
    }

    /// Accessible description naming the resolution and frame rate tier.
    var accessibilityLabel: String {
        switch self {
        case .smooth: String(localized: "流畅：1280 宽，60 帧")
        case .balanced: String(localized: "均衡：1920 宽，60 帧")
        case .hd: String(localized: "高清：2560 宽，60 帧")
        case .original: String(localized: "原画：3840 宽，120 帧")
        }
    }

    var systemImage: String {
        switch self {
        case .smooth: "speedometer"
        case .balanced: "dial.medium"
        case .hd: "4k.tv"
        case .original: "sparkles.tv"
        }
    }

    /// `reconfigure` keeps the stream and control alive; the host applies the
    /// new encoder settings and emits a fresh keyframe on its own.
    var reconfigureMessage: [String: Any] {
        ["type": "reconfigure", "fps": fps, "maxWidth": maxWidth, "bitrate": bitrateKbps, "quality": quality]
    }
}

/// The clarityV1 ladder is intentionally separate from `DesktopQualityPreset`.
/// The latter is a frozen legacy protocol table and remains byte-compatible for
/// old hosts and its existing tests.
nonisolated enum DesktopLiveQualityPreset: String, CaseIterable, Identifiable, Sendable {
    case smooth
    case balanced
    case hd
    case original
    case original120

    var id: String { rawValue }

    static func stored(_ raw: String?) -> DesktopLiveQualityPreset {
        raw.flatMap(Self.init(rawValue:)) ?? .balanced
    }

    var title: String {
        switch self {
        case .smooth: String(localized: "流畅")
        case .balanced: String(localized: "均衡")
        case .hd: String(localized: "高清")
        case .original: String(localized: "原画")
        case .original120: String(localized: "原画 120")
        }
    }

    var systemImage: String {
        switch self {
        case .smooth: "speedometer"
        case .balanced: "dial.medium"
        case .hd: "4k.tv"
        case .original, .original120: "sparkles.tv"
        }
    }

    var maxWidth: Int {
        switch self {
        case .smooth: 1920
        case .balanced: 2560
        case .hd: 3456
        case .original, .original120: 3840
        }
    }

    var bitrateKbps: Int {
        switch self {
        case .smooth: 5_000
        case .balanced: 10_000
        case .hd: 18_000
        case .original, .original120: 28_000
        }
    }

    var quality: Int {
        switch self {
        case .smooth: 65
        case .balanced: 80
        case .hd: 88
        case .original, .original120: 95
        }
    }

    func fps(highFrameRateSupported: Bool, requested: Int = 60) -> Int {
        guard highFrameRateSupported else { return 60 }
        if self == .original120 { return 120 }
        return self == .original && requested >= 120 ? 120 : 60
    }

    var accessibilityLabel: String {
        "\(title)：\(maxWidth) 宽，\(self == .original120 ? 120 : 60) 帧"
    }

    var target: DesktopStreamQualityTarget {
        .init(fps: self == .original120 ? 120 : 60, maxWidth: maxWidth, bitrateKbps: bitrateKbps)
    }

    func target(highFrameRateSupported: Bool, requestedFPS: Int = 60) -> DesktopStreamQualityTarget {
        .init(fps: fps(highFrameRateSupported: highFrameRateSupported, requested: requestedFPS),
              maxWidth: maxWidth, bitrateKbps: bitrateKbps)
    }

    func reconfigureMessage(fps: Int) -> [String: Any] {
        ["type": "reconfigure", "fps": fps, "maxWidth": maxWidth,
         "bitrate": bitrateKbps, "quality": quality]
    }

    var reconfigureMessage: [String: Any] { reconfigureMessage(fps: 60) }
}

nonisolated struct DesktopStreamQualityTarget: Equatable, Sendable {
    let fps: Int
    let maxWidth: Int
    let bitrateKbps: Int
}

/// The host-confirmed target from `meta`, kept distinct from the measured
/// frame size and receive throughput shown by the live status UI.
nonisolated struct DesktopStreamQualityConfirmation: Equatable, Sendable {
    let fps: Int
    let maxWidth: Int
    let bitrateKbps: Int

    init?(object: [String: Any]) {
        guard let fps = object["fps"] as? Int,
              let maxWidth = object["maxWidth"] as? Int,
              let bitrateKbps = object["bitrate"] as? Int else { return nil }
        self.fps = fps
        self.maxWidth = maxWidth
        self.bitrateKbps = bitrateKbps
    }
}

/// Bidirectional text clipboard wire payloads shared by the socket and tests.
nonisolated enum DesktopClipboardRequest {
    static func set(_ text: String) -> [String: Any] { ["type": "clipboard_set", "text": text] }
    static var get: [String: Any] { ["type": "clipboard_get"] }
}

/// Tracks the last text written to the pasteboard so a host `clipboard_sync`
/// echoing what this device just sent never bounces back as a "synced" notice.
nonisolated struct DesktopClipboardSyncState: Equatable, Sendable {
    private(set) var lastSyncedText: String?
    private(set) var lastPushedText: String?

    /// Returns true when the host text is new and should land on the pasteboard.
    mutating func acceptHostText(_ text: String) -> Bool {
        guard !text.isEmpty, text != lastSyncedText, text != lastPushedText else { return false }
        lastSyncedText = text
        lastPushedText = nil
        return true
    }

    mutating func didPush(_ text: String) {
        guard !text.isEmpty else { return }
        lastPushedText = text
        lastSyncedText = nil
    }

    /// A local copy changes the phone clipboard; forget it so the next host
    /// sync of that same text is still applied after a round trip.
    mutating func forgetLocalCopy() { lastSyncedText = nil }

    mutating func reset() {
        lastSyncedText = nil
        lastPushedText = nil
    }
}
