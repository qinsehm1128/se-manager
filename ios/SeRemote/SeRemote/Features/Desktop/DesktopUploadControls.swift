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

/// Compact progress over the canvas. Tapping it lists the files; a finished
/// batch opens the same list once with receipts to copy.
struct DesktopUploadStatus: View {
    let queue: DesktopUploadQueue

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @State private var listVisible = false

    private var busy: Bool { queue.isActive || queue.preparing > 0 }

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
        .onChange(of: queue.completion) { _, _ in presentIfNeeded() }
        .onAppear { presentIfNeeded() }
    }

    private func presentIfNeeded() {
        guard queue.takeCompletion() else { return }
        listVisible = true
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
    @State private var copiedID: UUID?
    @State private var feedback: String?
    @State private var feedbackToken = 0

    private var done: Int { queue.items.count { $0.state == .done } }
    private var failed: Int {
        queue.items.count { if case .failed = $0.state { true } else { false } }
    }
    private var busy: Bool { queue.isActive || queue.preparing > 0 }
    private var total: Int { queue.items.count + queue.preparing }

    private var summary: String {
        if busy {
            if queue.items.isEmpty {
                return String(localized: "Preparing…", table: "DesktopControl")
            }
            return String(localized: "Uploading \(done) of \(total)", table: "DesktopControl")
        }
        if failed == 0 {
            return String(localized: "\(done) uploaded", table: "DesktopControl")
        }
        if done == 0 {
            return String(localized: "\(failed) failed", table: "DesktopControl")
        }
        return String(localized: "\(done) uploaded · \(failed) failed", table: "DesktopControl")
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(spacing: 0) {
                    header
                    ForEach(queue.items) { row($0) }
                    if queue.preparing > 0 { ProgressView().frame(minHeight: 52) }
                }
                .padding(.horizontal, 20)
            }
            .background(theme.sheetSurface)
            .overlay(alignment: .bottom) { feedbackToast }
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
        .task(id: feedbackToken) {
            guard feedback != nil else { return }
            do { try await Task.sleep(for: .seconds(1.6)) } catch { return }
            feedback = nil
            copiedID = nil
        }
    }

    private var header: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(verbatim: summary)
                .font(SeNocturneType.font(13, weight: .semibold))
                .foregroundStyle(palette.ink)
                .accessibilityIdentifier("desktop.upload.summary")
            Spacer(minLength: 8)
            if !queue.successPaths.isEmpty {
                Button { copyAll() } label: {
                    Label(String(localized: "Copy All", table: "DesktopControl"), systemImage: "doc.on.doc")
                        .font(SeNocturneType.font(12, weight: .semibold))
                        .foregroundStyle(palette.accent)
                        .padding(.horizontal, 10)
                        .frame(minHeight: 36)
                        .background(palette.accent.opacity(0.12), in: Capsule())
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .frame(minHeight: 44)
                .accessibilityIdentifier("desktop.upload.copyAll")
            }
        }
        .padding(.vertical, 8)
    }

    @ViewBuilder private var feedbackToast: some View {
        if let feedback {
            Text(verbatim: feedback)
                .font(SeNocturneType.font(12, weight: .semibold))
                .foregroundStyle(palette.ink)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(theme.sheetSurface.opacity(0.96), in: Capsule())
                .overlay(Capsule().strokeBorder(theme.insetStroke, lineWidth: 1))
                .padding(.bottom, 14)
                .transition(.opacity)
                .accessibilityIdentifier("desktop.upload.copyFeedback")
        }
    }

    private func row(_ item: DesktopUploadQueue.Item) -> some View {
        HStack(spacing: 4) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    stateIcon(item.state)
                    Text(verbatim: item.receipt?.fileName ?? item.name)
                        .font(SeNocturneType.font(13))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                switch item.state {
                case .waiting, .sending:
                    ProgressView(value: item.fraction).tint(palette.accent)
                case .done:
                    HStack(spacing: 8) {
                        Text(verbatim: item.path ?? "")
                            .font(SeNocturneType.font(11, mono: true))
                            .foregroundStyle(palette.inkSecondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .textSelection(.enabled)
                            .accessibilityIdentifier("desktop.upload.path")
                        Text(item.size, format: .byteCount(style: .file))
                            .font(SeNocturneType.font(11, mono: true))
                            .foregroundStyle(palette.inkTertiary)
                            .fixedSize()
                    }
                case .failed(let error):
                    Text(verbatim: error.message)
                        .font(SeNocturneType.font(11))
                        .foregroundStyle(palette.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if item.state == .done {
                copyButton(item)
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

    @ViewBuilder private func stateIcon(_ state: DesktopUploadQueue.State) -> some View {
        switch state {
        case .done:
            Image(systemName: "checkmark.circle.fill").foregroundStyle(palette.live)
        case .failed:
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(palette.warning)
        case .waiting, .sending:
            EmptyView()
        }
    }

    private func copyButton(_ item: DesktopUploadQueue.Item) -> some View {
        let copied = copiedID == item.id
        return Button { copy(item) } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .foregroundStyle(copied ? palette.live : palette.inkSecondary)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(String(localized: "Copy Path", table: "DesktopControl")))
        .accessibilityIdentifier("desktop.upload.copy")
    }

    private func copy(_ item: DesktopUploadQueue.Item) {
        guard let path = item.path else { return }
        UIPasteboard.general.string = path
        copiedID = item.id
        announce(String(localized: "Copied", table: "DesktopControl"))
    }

    private func copyAll() {
        let paths = queue.successPaths
        guard !paths.isEmpty else { return }
        UIPasteboard.general.string = queue.successPathsText
        copiedID = nil
        announce(paths.count == 1
            ? String(localized: "Copied", table: "DesktopControl")
            : String(localized: "Copied \(paths.count) paths", table: "DesktopControl"))
    }

    private func announce(_ text: String) {
        feedback = text
        feedbackToken += 1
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
