import CoreGraphics
import Foundation
import Testing
@testable import SeRemote

@Suite("Mobile interaction rules")
@MainActor
struct MobileInteractionTests {
    private func decode<T: Decodable>(_ json: String) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(json.utf8))
    }

    @Test("Drafts stay with their conversation")
    func draftsByConversation() {
        let chat = ChatStore()
        chat.boundConversationId = "a"
        chat.draft = "for a"
        chat.boundConversationId = "b"
        #expect(chat.draft.isEmpty)
        chat.boundConversationId = "a"
        #expect(chat.draft == "for a")
    }

    @Test("A prompt refused before it was sent returns to the composer")
    func refusedPromptKeepsText() async throws {
        let chat = ChatStore()
        chat.attach(socket: AcpSocket())
        chat.boundConversationId = "a"
        chat.draft = "hello"
        let prompt = try #require(chat.takePrompt(for: nil))
        #expect(chat.draft.isEmpty)

        await chat.send(prompt, in: nil)

        #expect(chat.draft == "hello")
        #expect(chat.messages.isEmpty)
        #expect(chat.errorMessage != nil)
    }

    @Test("A failed bubble survives a retry that is refused")
    func refusedRetryKeepsBubble() async {
        let chat = ChatStore()
        chat.attach(socket: AcpSocket())
        let failed = ChatMessage(id: "turn:1", role: .user, text: "hello", streaming: false, delivery: .failed)
        chat.messages = [failed]
        await chat.retry(failed)
        #expect(chat.messages.map(\.id) == ["turn:1"])
    }

    @Test("One-tap approval only ever allows a request once")
    func approveOnce() {
        let always = PermissionChoice(id: "always", name: "Always allow", kind: "allow_always")
        let once = PermissionChoice(id: "once", name: "Allow", kind: "allow_once")
        #expect(LivePresentation.approveOnceOption([always, once])?.id == "once")
        #expect(LivePresentation.approveOnceOption([always]) == nil)
        #expect(LivePresentation.approveOnceOption([
            .init(id: "allow_always", name: "Always"), .init(id: "allow_once", name: "Allow"),
        ])?.id == "allow_once")
        #expect(LivePresentation.approveOnceOption([
            .init(id: "reject_once", name: "Reject once"), .init(id: "allow", name: "Allow"),
        ]) == nil)
    }

    @Test("The palette marks only the open conversation as waiting or running")
    func paletteStatus() throws {
        let conversations: [HostConversation] = try decode("""
        [{"conversationId":"a","workspaceCwd":"/work","lifecycleState":"ready"},
         {"conversationId":"b","workspaceCwd":"/work","lifecycleState":"ready"}]
        """)
        func statuses(running: Bool, waiting: Bool) -> [LiveSessionStatus?] {
            CommandPaletteMapping.entries(
                conversations: conversations, projects: [], query: "/work",
                activeConversationID: "b", isRunning: running, needsAttention: waiting
            ).map(\.item.status)
        }
        #expect(statuses(running: true, waiting: true) == [nil, .needsYou])
        #expect(statuses(running: true, waiting: false) == [nil, .running])
        #expect(statuses(running: false, waiting: false) == [nil, nil])
    }

    @Test("A removed host asks for pairing instead of looking online or busy")
    func removedHost() {
        var link = RemoteLink(id: UUID(), title: "studio", accessURL: URL(string: "https://192.168.1.20")!, bearer: "t")
        func row(_ phase: SessionPhase) -> RemoteMacsView.MacPresentation? {
            RemoteMacsPresentation.present(
                saved: [link], active: link, path: nil, pathStats: nil, frameSize: .zero,
                hostState: nil, phase: phase, filter: false
            ).first
        }
        #expect(row(.connecting)?.isConnecting == true)
        #expect(row(.connecting)?.needsPairing == false)
        link.isRevoked = true
        #expect(row(.connecting)?.isConnecting == false)
        #expect(row(.connected)?.isOnline == false)
        #expect(row(.connected)?.needsPairing == true)
    }

    @Test("Closing a quick terminal names every shell it ends")
    func endedTerminals() throws {
        let record: QuickTerminalRecordWire = try decode("""
        {"schemaVersion":1,"id":"q","title":"Quick","target":{"kind":"workspace"},"cwd":"/home/me",
         "createdAtUtc":"2026-11-10T00:00:00Z","updatedAtUtc":"2026-11-10T00:00:00Z",
         "terminalId":"t1","terminalIds":["t1","t2"],"origin":"created"}
        """)
        #expect(TerminalHubEdits.Destruction.closeQuick(record).terminalIDs == ["t1", "t2"])
        #expect(TerminalHubEdits.Destruction.deleteQuick(record).terminalIDs == ["t1", "t2"])
    }
}
