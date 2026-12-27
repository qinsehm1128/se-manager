import SwiftUI

/// Rename, close and delete for the terminal hub and the in-terminal switcher,
/// so both ask the same question before a process on the host ends.
@MainActor
@Observable
final class TerminalHubEdits {
    enum Destruction: Identifiable {
        case closeQuick(QuickTerminalRecordWire)
        case deleteQuick(QuickTerminalRecordWire)
        case closeShell(QuickTerminalRecordWire?, TerminalHubIndex.Shell)

        var id: String {
            switch self {
            case .closeQuick(let record): "close-\(record.id)"
            case .deleteQuick(let record): "delete-\(record.id)"
            case .closeShell(_, let shell): "shell-\(shell.id)"
            }
        }

        /// Host terminals that end with this action.
        var terminalIDs: Set<String> {
            switch self {
            case .closeQuick(let record), .deleteQuick(let record):
                Set(record.terminalIds + [record.terminalId].compactMap { $0 })
            case .closeShell(_, let shell): [shell.id]
            }
        }

        var title: String {
            switch self {
            case .closeQuick: hubText("Close its running shells?")
            case .deleteQuick: hubText("Delete this quick terminal?")
            case .closeShell: hubText("Close this shell?")
            }
        }

        var action: String {
            switch self {
            case .closeQuick: hubText("Close shells")
            case .deleteQuick: hubText("Delete")
            case .closeShell: hubText("Close shell")
            }
        }

        var message: String {
            switch self {
            case .closeQuick(let record):
                hubText("End all running shells for \(QuickTerminalPresentation.title(record))? Unsaved work may be lost. The shortcut and folder are kept.")
            case .deleteQuick(let record):
                hubText("Delete \(QuickTerminalPresentation.title(record)) and end all its running shells? The host folder is kept.")
            case .closeShell(_, let shell):
                hubText("End \(shell.title) on the host? Unsaved work may be lost.")
            }
        }
    }

    var renaming: QuickTerminalRecordWire?
    var renameTitle = ""
    var pending: Destruction?
    var errorMessage: String?
    private(set) var busy = false

    func beginRename(_ record: QuickTerminalRecordWire?) {
        guard let record else { return }
        renameTitle = record.title ?? ""
        renaming = record
    }

    func rename(in session: WorkspaceSession) async {
        guard let record = renaming else { return }
        renaming = nil
        await run("rename") {
            let title = renameTitle.trimmingCharacters(in: .whitespacesAndNewlines)
            try await session.quickTerminals.rename(id: record.id, title: title.isEmpty ? nil : title)
        }
    }

    func destroy(_ item: Destruction, in session: WorkspaceSession) async {
        pending = nil
        await run("end") {
            switch item {
            case .closeQuick(let record):
                try await session.quickTerminals.close(id: record.id)
            case .deleteQuick(let record):
                try await session.quickTerminals.delete(id: record.id)
            case .closeShell(let record, let shell):
                if let record {
                    try await session.quickTerminals.closeTerminal(id: record.id, terminalId: shell.id)
                } else {
                    try await session.terminalSocket.terminate(terminalId: shell.id)
                }
            }
        }
    }

    private func run(_ operation: String, _ body: () async throws -> Void) async {
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            try await body()
        } catch {
            errorMessage = error.localizedDescription
            HostLog.session.error("Terminal hub edit failed operation=\(operation, privacy: .public)")
        }
    }
}

private struct TerminalHubDialogs: ViewModifier {
    @Bindable var edits: TerminalHubEdits
    let session: WorkspaceSession
    let willEnd: (Set<String>) async -> Void
    let onDone: () async -> Void

    func body(content: Content) -> some View {
        content
            .alert(hubText("Rename quick terminal"), isPresented: Binding(
                get: { edits.renaming != nil },
                set: { if !$0 { edits.renaming = nil } }
            )) {
                TextField(hubText("Title"), text: $edits.renameTitle)
                Button(hubText("Cancel"), role: .cancel) { edits.renaming = nil }
                Button(hubText("Rename")) {
                    Task {
                        await edits.rename(in: session)
                        await onDone()
                    }
                }
            }
            .confirmationDialog(
                edits.pending?.title ?? "",
                isPresented: Binding(get: { edits.pending != nil }, set: { if !$0 { edits.pending = nil } }),
                titleVisibility: .visible,
                presenting: edits.pending
            ) { item in
                Button(item.action, role: .destructive) {
                    Task {
                        await willEnd(item.terminalIDs)
                        await edits.destroy(item, in: session)
                        await onDone()
                    }
                }
                Button(hubText("Cancel"), role: .cancel) { edits.pending = nil }
            } message: { item in
                Text(verbatim: item.message)
            }
    }
}

extension View {
    /// `willEnd` runs after the confirmation and before the host ends the
    /// terminals, so a page that shows one of them can leave first.
    func terminalHubDialogs(
        _ edits: TerminalHubEdits,
        session: WorkspaceSession,
        willEnd: @escaping (Set<String>) async -> Void = { _ in },
        onDone: @escaping () async -> Void
    ) -> some View {
        modifier(TerminalHubDialogs(edits: edits, session: session, willEnd: willEnd, onDone: onDone))
    }
}
