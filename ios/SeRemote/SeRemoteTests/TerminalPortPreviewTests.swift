import Foundation
import Testing
@testable import SeRemote

@Suite("Port preview policy")
struct PortPreviewPolicyTests {
    private func port(
        port: Int = 5037,
        processName: String = "adb",
        url: String = "tcp://127.0.0.1:5037",
        protocolName: String = "tcp"
    ) -> HostListeningPort {
        HostListeningPort(
            port: port,
            pid: 100,
            processName: processName,
            cwd: nil,
            worktreePath: nil,
            url: url,
            protocolName: protocolName
        )
    }

    @Test("http and https listeners stay previewable, including on unusual ports")
    func webProtocolsPreviewable() {
        #expect(port(port: 5173, processName: "vite", url: "http://localhost:5173", protocolName: "http").canPreviewInBrowser)
        #expect(port(port: 8443, processName: "node", url: "https://localhost:8443", protocolName: "https").canPreviewInBrowser)
        // A normal website on an unusual port must not be hard-blocked.
        #expect(port(port: 5037, processName: "node", url: "http://localhost:5037", protocolName: "http").canPreviewInBrowser)
        #expect(port(port: 9123, processName: "ruby", url: "http://localhost:9123", protocolName: "http").canPreviewInBrowser)
    }

    @Test("Raw tcp listeners such as adb cannot open in a browser")
    func nonWebCannotPreview() {
        let adb = port()
        #expect(!adb.canPreviewInBrowser)
        #expect(adb.previewScheme == nil)
        #expect(adb.localAddress == "127.0.0.1:5037")

        let ssh = port(port: 22, processName: "sshd", url: "tcp://127.0.0.1:22", protocolName: "tcp")
        #expect(!ssh.canPreviewInBrowser)
    }

    @Test("Old hosts that guessed http for adb are still treated as non-web")
    func legacyHostAdbProcessName() {
        let legacy = port(
            port: 5037,
            processName: "adb",
            url: "http://localhost:5037",
            protocolName: "http"
        )
        #expect(!legacy.canPreviewInBrowser)
        #expect(!port(processName: "ADB", url: "http://localhost:5037", protocolName: "http").canPreviewInBrowser)
        #expect(!port(processName: "/usr/local/bin/adb", url: "http://localhost:5037", protocolName: "http").canPreviewInBrowser)
        #expect(!port(processName: "adb.exe", url: "http://localhost:5037", protocolName: "http").canPreviewInBrowser)
        // A web server whose name merely contains "adb" is not blocked.
        #expect(port(processName: "adb-helper", url: "http://localhost:5037", protocolName: "http").canPreviewInBrowser)
    }

    @Test("Dangerous or unknown schemes are rejected")
    func rejectsDangerousSchemes() {
        #expect(!port(processName: "node", url: "javascript://evil.example/x", protocolName: "http").canPreviewInBrowser)
        #expect(!port(processName: "node", url: "http://localhost:3000", protocolName: "javascript").canPreviewInBrowser)
        #expect(!port(processName: "node", url: "http://localhost:3000", protocolName: "file").canPreviewInBrowser)
        #expect(!port(processName: "node", url: "http://localhost:3000", protocolName: "ftp").canPreviewInBrowser)
    }

    @Test("Local address falls back to loopback when the host URL is absent")
    func localAddressFallback() {
        #expect(port(port: 6379, url: "", protocolName: "tcp").localAddress == "127.0.0.1:6379")
        #expect(port(port: 3000, url: "http://localhost:3000", protocolName: "http").localAddress == "localhost:3000")
    }

    @Test("Session preview URL only allows http and https")
    func sessionSafePreviewURL() {
        #expect(WorkspaceSession.safePreviewURL(URL(string: "http://192.168.1.5:5173/")) == URL(string: "http://192.168.1.5:5173/"))
        #expect(WorkspaceSession.safePreviewURL(URL(string: "https://example.ts.net:8443/")) == URL(string: "https://example.ts.net:8443/"))
        #expect(WorkspaceSession.safePreviewURL(URL(string: "javascript:alert(1)")) == nil)
        #expect(WorkspaceSession.safePreviewURL(URL(string: "file:///etc/passwd")) == nil)
        #expect(WorkspaceSession.safePreviewURL(URL(string: "data:text/html,hi")) == nil)
        #expect(WorkspaceSession.safePreviewURL(URL(string: "tcp://127.0.0.1:5037")) == nil)
        #expect(WorkspaceSession.safePreviewURL(URL(string: "ftp://example.com/x")) == nil)
        #expect(WorkspaceSession.safePreviewURL(nil) == nil)
    }
}
