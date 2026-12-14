import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

private let token = "desktop-token-0123456789"
private let base: [JSONValue] = ["health", "pull_file", "push_file", "install_app", "list_apps"].map { JSONValue.string($0) }
private let desktopNames: [JSONValue] = Desktop.allMethods.map { JSONValue.string($0) }

/// A stand-in for `MacDesktop` (AppKit and CoreGraphics exist only on macOS):
/// records what it was asked and answers from its fields.
final class FakeDesktop: DesktopServices, @unchecked Sendable {
    private let lock = NSLock()
    private var _opened: [URL] = []
    private var _clipboard: String?
    var openError: ProtocolError?
    var modes: [DisplayMode] = [
        DisplayMode(width: 1440, height: 900, hiDPI: false, refreshRate: 60),
        DisplayMode(width: 1920, height: 1080, hiDPI: false, refreshRate: 60),
        DisplayMode(width: 2880, height: 1800, hiDPI: true, refreshRate: 60),
    ]
    var current = DisplayMode(width: 1440, height: 900, hiDPI: false, refreshRate: 60)
    var methods: Set<String> = Set(Desktop.allMethods)

    var opened: [URL] { lock.lock(); defer { lock.unlock() }; return _opened }
    var clipboard: String? {
        get { lock.lock(); defer { lock.unlock() }; return _clipboard }
        set { lock.lock(); _clipboard = newValue; lock.unlock() }
    }

    func openURL(_ url: URL) throws {
        if let openError { throw openError }
        lock.lock()
        _opened.append(url)
        lock.unlock()
    }

    func clipboardText() throws -> String? { clipboard }

    func setClipboardText(_ text: String) throws { clipboard = text }

    func setDisplaySize(_ request: DisplaySizeRequest) throws -> DisplayMode {
        guard let i = DisplayMode.nearest(to: request, in: modes, current: current) else {
            throw ProtocolError(.failed, "no modes")
        }
        current = modes[i]
        return modes[i]
    }
}

/// `open_url`, the clipboard and `set_display_size` end to end: a fake host,
/// the real daemon (server and hub) and a real session helper with a fake
/// desktop, over Unix sockets.
final class DesktopRelayTests: XCTestCase {
    private var server: AgentServer?
    private var hub: SessionHelperHub?
    private var helper: SessionHelper?
    private var agentPath = ""
    private var hubPath = ""
    private let desktop = FakeDesktop()

    override func setUpWithError() throws {
        let tag = UUID().uuidString.prefix(8)
        agentPath = "/tmp/dlda-\(tag).sock"
        hubPath = "/tmp/dldh-\(tag).sock"
        let uid = getuid()
        let hub = SessionHelperHub(listener: try SocketListener.unix(path: hubPath, mode: 0o666),
                                   policy: { $0 == uid })
        hub.start()
        self.hub = hub
        let server = AgentServer(listener: try SocketListener.unix(path: agentPath),
                                 registry: AgentServer.defaultRegistry(relay: hub),
                                 tokens: StaticTokenSource(token))
        hub.onChange = { [server] in server.capabilitiesChanged() }
        server.start()
        self.server = server
    }

    override func tearDown() {
        helper?.stop()
        server?.stop()
        hub?.stop()
    }

    private func host() throws -> FakeHost {
        let host = FakeHost(connection: try SocketConnection.connectUnix(path: agentPath))
        XCTAssertNotNil(try host.hello(token: token)["result"])
        return host
    }

    private func capabilities() throws -> JSONValue? {
        let h = FakeHost(connection: try SocketConnection.connectUnix(path: agentPath))
        return try h.hello(token: token)["result"]?["capabilities"]
    }

    private func startHelper(desktop: DesktopServices?) throws {
        let path = hubPath
        let helper = SessionHelper(connect: { try SocketConnection.connectUnix(path: path) }, apps: nil, desktop: desktop, uiTree: nil)
        helper.start(retry: 0.05, refusedRetry: 0.05)
        self.helper = helper
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5), "helper did not connect")
    }

    // MARK: advertised only with the helper

    func testWithoutHelperDesktopMethodsAreUnsupported() throws {
        XCTAssertEqual(try capabilities(), .array(base))
        let h = try host()
        let calls: [(String, [String: JSONValue])] = [
            ("open_url", ["url": .string("https://example.com")]),
            ("clipboard_get", [:]),
            ("clipboard_set", ["text": .string("x")]),
            ("set_display_size", ["width": .int(1920), "height": .int(1080)]),
        ]
        for (method, params) in calls {
            let reply = try h.call(method, params)
            XCTAssertEqual(reply["error"]?["code"], .string("unsupported"), method)
            XCTAssertTrue(reply["error"]?["message"]?.stringValue?.contains("not connected") ?? false, method)
        }
        let message = try h.call("health")["result"]?["message"]?.stringValue ?? ""
        XCTAssertTrue(message.contains("open_url"), message)
        XCTAssertTrue(desktop.opened.isEmpty)
    }

    func testHelperWithDesktopAdvertisesThem() throws {
        try startHelper(desktop: desktop)
        XCTAssertEqual(try capabilities(), .array(base + [.string("exec")] + desktopNames))
        helper?.stop()
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(connected: false, timeout: 5))
        XCTAssertEqual(try capabilities(), .array(base))
    }

    func testHelperWithoutDesktopOffersOnlyExec() throws {
        // A Linux build (no AppKit): the helper registers only exec.
        try startHelper(desktop: nil)
        XCTAssertEqual(try capabilities(), .array(base + [.string("exec")]))
        let reply = try host().call("clipboard_get")
        XCTAssertEqual(reply["error"]?["code"], .string("unsupported"))
    }

    func testHelperAdvertisesOnlyWhatItsDesktopServes() throws {
        desktop.methods = ["clipboard_get", "clipboard_set"]
        try startHelper(desktop: desktop)
        XCTAssertEqual(try capabilities(), .array(base + ["exec", "clipboard_get", "clipboard_set"].map { JSONValue.string($0) }))
        let reply = try host().call("open_url", ["url": .string("https://example.com")])
        XCTAssertEqual(reply["error"]?["code"], .string("unsupported"))
    }

    // MARK: open_url

    func testOpenURL() throws {
        try startHelper(desktop: desktop)
        let h = try host()
        for url in ["https://example.com/a?b=c#d", "http://localhost:8080/", "mailto:someone@example.com", "x-devicelab+test.1:open"] {
            let reply = try h.call("open_url", ["url": .string(url)])
            XCTAssertEqual(reply["result"], .object([:]), url)
        }
        XCTAssertEqual(desktop.opened.map(\.absoluteString),
                       ["https://example.com/a?b=c#d", "http://localhost:8080/", "mailto:someone@example.com", "x-devicelab+test.1:open"])
    }

    func testOpenURLBadParams() throws {
        try startHelper(desktop: desktop)
        let h = try host()
        let bad: [[String: JSONValue]] = [
            [:],
            ["url": .int(3)],
            ["url": .string("")],
            ["url": .string("example.com")],
            ["url": .string("/etc/hosts")],
            ["url": .string("://nothing")],
            ["url": .string("1http://example.com")],
            ["url": .string("https://exa mple.com")],
            ["url": .string("https://example.com/\n")],
            ["url": .string("ht_tp://example.com")],
        ]
        for params in bad {
            let reply = try h.call("open_url", params)
            XCTAssertEqual(reply["error"]?["code"], .string("bad_params"), "\(params)")
        }
        XCTAssertTrue(desktop.opened.isEmpty)
    }

    func testOpenURLFailure() throws {
        desktop.openError = ProtocolError(.failed, "no application opens nope: URLs in this guest")
        try startHelper(desktop: desktop)
        let reply = try host().call("open_url", ["url": .string("nope:thing")])
        XCTAssertEqual(reply["error"]?["code"], .string("failed"))
        XCTAssertEqual(reply["error"]?["message"], .string("no application opens nope: URLs in this guest"))
    }

    // MARK: clipboard

    func testClipboardRoundTrip() throws {
        try startHelper(desktop: desktop)
        let h = try host()
        XCTAssertEqual(try h.call("clipboard_get")["result"], .object(["text": .null]))
        let text = "héllo\nwörld \u{1F600}"
        XCTAssertEqual(try h.call("clipboard_set", ["text": .string(text)])["result"], .object([:]))
        XCTAssertEqual(desktop.clipboard, text)
        XCTAssertEqual(try h.call("clipboard_get")["result"], .object(["text": .string(text)]))
        XCTAssertEqual(try h.call("clipboard_set", ["text": .string("")])["result"], .object([:]))
        XCTAssertEqual(try h.call("clipboard_get")["result"], .object(["text": .string("")]))
    }

    func testClipboardSetBadParams() throws {
        try startHelper(desktop: desktop)
        let h = try host()
        for params: [String: JSONValue] in [[:], ["text": .null], ["text": .int(1)], ["text": .array([])]] {
            XCTAssertEqual(try h.call("clipboard_set", params)["error"]?["code"], .string("bad_params"), "\(params)")
        }
        XCTAssertNil(desktop.clipboard)
    }

    // MARK: set_display_size

    func testSetDisplaySize() throws {
        try startHelper(desktop: desktop)
        let h = try host()
        let exact = try h.call("set_display_size", ["width": .int(1920), "height": .int(1080)])
        XCTAssertEqual(exact["result"], .object(["width": .int(1920), "height": .int(1080)]))
        // Not offered: the nearest mode is set and reported.
        let near = try h.call("set_display_size", ["width": .int(1500), "height": .int(950)])
        XCTAssertEqual(near["result"], .object(["width": .int(1440), "height": .int(900)]))
        let retina = try h.call("set_display_size", ["width": .int(2880), "height": .int(1800), "dpi": .int(220)])
        XCTAssertEqual(retina["result"], .object(["width": .int(2880), "height": .int(1800)]))
    }

    func testSetDisplaySizeBadParams() throws {
        try startHelper(desktop: desktop)
        let h = try host()
        let bad: [[String: JSONValue]] = [
            [:],
            ["width": .int(1920)],
            ["width": .int(0), "height": .int(1080)],
            ["width": .int(-1), "height": .int(1080)],
            ["width": .string("1920"), "height": .int(1080)],
            ["width": .double(1920.5), "height": .int(1080)],
            ["width": .int(100_000), "height": .int(1080)],
            ["width": .int(1920), "height": .int(1080), "dpi": .int(0)],
            ["width": .int(1920), "height": .int(1080), "dpi": .string("x")],
        ]
        for params in bad {
            XCTAssertEqual(try h.call("set_display_size", params)["error"]?["code"], .string("bad_params"), "\(params)")
        }
        XCTAssertEqual(desktop.current, DisplayMode(width: 1440, height: 900, hiDPI: false, refreshRate: 60))
    }
}

/// The portable pieces without sockets.
final class DesktopUnitTests: XCTestCase {
    func testNearestModePrefersDistanceThenScaleThenRate() {
        let modes = [
            DisplayMode(width: 1920, height: 1080, hiDPI: false, refreshRate: 60),
            DisplayMode(width: 1920, height: 1080, hiDPI: true, refreshRate: 60),
            DisplayMode(width: 1920, height: 1080, hiDPI: true, refreshRate: 30),
            DisplayMode(width: 2560, height: 1600, hiDPI: false, refreshRate: 60),
        ]
        let current = DisplayMode(width: 2560, height: 1600, hiDPI: true, refreshRate: 30)
        // No dpi: keep the current scale (HiDPI) and refresh rate.
        XCTAssertEqual(DisplayMode.nearest(to: DisplaySizeRequest(width: 1900, height: 1100), in: modes, current: current), 2)
        // dpi below 144 asks for 1x.
        XCTAssertEqual(DisplayMode.nearest(to: DisplaySizeRequest(width: 1920, height: 1080, dpi: 96), in: modes, current: current), 0)
        // Distance wins over scale.
        XCTAssertEqual(DisplayMode.nearest(to: DisplaySizeRequest(width: 2500, height: 1600, dpi: 220), in: modes, current: nil), 3)
        XCTAssertNil(DisplayMode.nearest(to: DisplaySizeRequest(width: 1, height: 1), in: [], current: nil))
    }

    func testClipboardTooLargeForOneMessageFails() throws {
        let desktop = FakeDesktop()
        desktop.clipboard = String(repeating: "a", count: 2000)
        XCTAssertThrowsError(try Desktop.handle("clipboard_get", [:], with: desktop, maxMessageBytes: 1024)) { error in
            XCTAssertEqual((error as? ProtocolError)?.code, .failed)
        }
        desktop.clipboard = String(repeating: "a", count: 100)
        XCTAssertEqual(try Desktop.handle("clipboard_get", [:], with: desktop, maxMessageBytes: 1024),
                       .object(["text": .string(String(repeating: "a", count: 100))]))
    }

    func testPlatformDefault() {
        #if os(macOS)
        XCTAssertEqual(Desktop.platformDefault()?.methods, Set(Desktop.allMethods))
        #else
        XCTAssertNil(Desktop.platformDefault())
        #endif
    }

    func testEveryDesktopMethodIsAProtocolMethodAndRelayed() {
        for method in Desktop.allMethods {
            XCTAssertTrue(ProtocolMethods.all.contains(method), method)
            XCTAssertTrue(SessionHelperProtocol.relayedMethods.contains(method), method)
        }
    }
}
