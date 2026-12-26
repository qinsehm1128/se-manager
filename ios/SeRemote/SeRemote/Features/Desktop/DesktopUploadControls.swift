import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

nonisolated enum DesktopUploadOrigin: String, Sendable {
    case photos, camera, files
}

/// Rows of the Upload menu, shared by the session page and fullscreen.
struct DesktopUploadMenuItems: View {
    let onPick: (DesktopUploadOrigin) -> Void

    var body: some View {
        Button { onPick(.photos) } label: {
            Label(String(localized: "Photos", table: "DesktopControl"), systemImage: "photo.on.rectangle")
        }
        if AttachmentCameraPicker.isAvailable {
            Button { onPick(.camera) } label: {
                Label(String(localized: "Camera", table: "DesktopControl"), systemImage: "camera")
            }
        }
        Button { onPick(.files) } label: {
            Label(String(localized: "Files", table: "DesktopControl"), systemImage: "folder")
        }
    }
}

extension View {
    /// Attach to a view that stays on screen: a menu or a collapsing bar would
    /// take the open picker down with it.
    func desktopUploadPicker(_ origin: Binding<DesktopUploadOrigin?>, queue: DesktopUploadQueue) -> some View {
        modifier(DesktopUploadPicker(origin: origin, queue: queue))
    }
}

private struct DesktopUploadPicker: ViewModifier {
    @Binding var origin: DesktopUploadOrigin?
    let queue: DesktopUploadQueue
    @State private var media: [PhotosPickerItem] = []

    func body(content: Content) -> some View {
        content
            .photosPicker(
                isPresented: presents(.photos), selection: $media, maxSelectionCount: 50,
                selectionBehavior: .ordered, matching: .any(of: [.images, .videos]),
                preferredItemEncoding: .current
            )
            .onChange(of: media) { _, picked in
                guard !picked.isEmpty else { return }
                media = []
                queue.add(media: picked)
            }
            .fileImporter(
                isPresented: presents(.files), allowedContentTypes: [.data], allowsMultipleSelection: true
            ) { result in
                switch result {
                case .success(let urls): queue.add(files: urls)
                case .failure: HostLog.session.info("desktop upload picker failed code=FILE_UNREADABLE")
                }
            }
            .fullScreenCover(isPresented: presents(.camera)) {
                AttachmentCameraPicker(
                    onCapture: { photo in
                        origin = nil
                        queue.add(photo: photo)
                    },
                    onCancel: { origin = nil }
                )
                .ignoresSafeArea()
            }
    }

    private func presents(_ kind: DesktopUploadOrigin) -> Binding<Bool> {
        Binding(get: { origin == kind }, set: { if !$0, origin == kind { origin = nil } })
    }
}

extension DesktopUploadQueue {
    func add(files urls: [URL]) {
        for url in urls {
            do { add(try DesktopUploadSource(url: url)) } catch { addUnreadable(name: url.lastPathComponent) }
        }
    }

    func add(media: [PhotosPickerItem]) {
        for item in media {
            prepare(name: String(localized: "Photo", table: "DesktopControl")) {
                guard let copy = try await item.loadTransferable(type: DesktopPickedMedia.self) else {
                    throw DesktopUploadError.unreadable
                }
                return try DesktopUploadSource(url: copy.url, temporary: true)
            }
        }
    }

    func add(photo: UIImage) {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd HH.mm.ss"
        let name = "Photo \(formatter.string(from: .now)).jpg"
        prepare(name: name) {
            let url = try DesktopUploadSource.temporaryURL(name: name)
            try await Self.writeJPEG(photo, to: url)
            return try DesktopUploadSource(url: url, temporary: true)
        }
    }

    @concurrent
    private nonisolated static func writeJPEG(_ image: UIImage, to url: URL) async throws {
        guard let data = image.jpegData(compressionQuality: 0.92) else { throw DesktopUploadError.unreadable }
        try data.write(to: url)
    }
}

/// Compact progress over the canvas. Tapping it lists the files.
struct DesktopUploadStatus: View {
    let queue: DesktopUploadQueue

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @State private var listVisible = false

    private var busy: Bool { queue.isActive || queue.preparing > 0 }
    private var settled: Bool { !busy && !queue.hasFailure && !listVisible && !queue.items.isEmpty }

    var body: some View {
        ZStack {
            if busy || !queue.items.isEmpty {
                Button { listVisible = true } label: {
                    HStack(spacing: 8) {
                        indicator
                        Text(verbatim: summary)
                            .font(SeNocturneType.font(11, mono: true))
                            .monospacedDigit()
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    .foregroundStyle(palette.ink)
                    .padding(.horizontal, 12)
                    .frame(maxWidth: 240, minHeight: 32)
                    .background(theme.sheetSurface.opacity(0.94), in: Capsule())
                    .overlay(Capsule().strokeBorder(theme.insetStroke, lineWidth: 1))
                    .fixedSize(horizontal: true, vertical: false)
                    .frame(minWidth: 44, minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text(String(localized: "Uploads", table: "DesktopControl")))
                .accessibilityValue(Text(verbatim: summary))
                .accessibilityIdentifier("desktop.upload.status")
            }
        }
        .sheet(isPresented: $listVisible) { DesktopUploadList(queue: queue) }
        .task(id: settled) {
            guard settled else { return }
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
            queue.clearFinished()
        }
    }

    @ViewBuilder private var indicator: some View {
        if queue.hasFailure, !busy {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(palette.warning)
        } else if !busy {
            Image(systemName: "checkmark").foregroundStyle(palette.live)
        } else if queue.isActive {
            Circle()
                .stroke(palette.stroke, lineWidth: 2.5)
                .overlay {
                    Circle()
                        .trim(from: 0, to: queue.fraction)
                        .stroke(palette.accent, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
                        .rotationEffect(.degrees(-90))
                }
                .frame(width: 14, height: 14)
        } else {
            ProgressView().controlSize(.mini)
        }
    }

    private var summary: String {
        let total = queue.items.count + queue.preparing
        if total == 1, let item = queue.items.first { return item.name }
        return "\(queue.items.count { $0.state == .done })/\(total)"
    }
}

private struct DesktopUploadList: View {
    let queue: DesktopUploadQueue

    @Environment(\.dismiss) private var dismiss
    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(queue.items) { row($0) }
                    if queue.preparing > 0 { ProgressView().frame(minHeight: 52) }
                }
                .padding(.horizontal, 20)
            }
            .background(theme.sheetSurface)
            .navigationTitle(Text(String(localized: "Uploads", table: "DesktopControl")))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button { dismiss() } label: { Text("Done").frame(minWidth: 44, minHeight: 44) }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .onChange(of: queue.items.isEmpty && queue.preparing == 0) { _, empty in
            if empty { dismiss() }
        }
    }

    private func row(_ item: DesktopUploadQueue.Item) -> some View {
        HStack(spacing: 4) {
            VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: item.name)
                    .font(SeNocturneType.font(13))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                switch item.state {
                case .waiting, .sending:
                    ProgressView(value: item.fraction).tint(palette.accent)
                case .done:
                    Text(item.size, format: .byteCount(style: .file))
                        .font(SeNocturneType.font(11, mono: true))
                        .foregroundStyle(palette.inkTertiary)
                case .failed(let error):
                    Text(verbatim: error.message)
                        .font(SeNocturneType.font(11))
                        .foregroundStyle(palette.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if item.state == .done {
                Image(systemName: "checkmark").foregroundStyle(palette.live).frame(width: 44, height: 44)
            } else {
                if queue.canRetry(item) {
                    iconButton("arrow.clockwise", label: String(localized: "Retry")) { queue.retry(item.id) }
                }
                iconButton("xmark", label: String(localized: "Cancel upload", table: "DesktopControl")) {
                    queue.remove(item.id)
                }
            }
        }
        .frame(minHeight: 60)
        .overlay(alignment: .bottom) { Rectangle().fill(theme.hairline).frame(height: 0.5) }
    }

    private func iconButton(_ image: String, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: image)
                .foregroundStyle(palette.inkSecondary)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(verbatim: label))
    }
}
