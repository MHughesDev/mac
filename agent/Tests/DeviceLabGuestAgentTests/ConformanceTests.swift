import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// DeviceLab's guest conformance vectors (agent/conformance/v1, pinned to DEVICELAB_SHA), played against the real
/// agent server over a Unix socket standing in for vsock, in the two profiles the spec names: without the
/// user-session helper (what a Mac with nobody logged in lists) and with it (a real `SessionHelper` connected to the
/// real hub, with stand-ins for what only macOS provides: the AX reader, the app controller and AppKit's desktop).
final class ConformanceTests: XCTestCase {
    private static let token = "conformance-token-0123456789abcdef"

    /// How the host reaches the guest: by connecting to the agent's listener (vsock in production), or by
    /// accepting the connection the agent dials out (the QEMU backend).
    private enum Transport: String {
        case listen
        case dialOut = "dial-out"
    }

    private var server: AgentServer?
    private var dialClient: DialOutClient?
    private var hostListener: SocketListener?
    private var hub: SessionHelperHub?
    private var helper: SessionHelper?
    private var dir = ""
    private var agentPath = ""

    override func tearDown() {
        helper?.stop()
        dialClient?.stop()
        hostListener?.closeListener()
        server?.stop()
        hub?.stop()
        helper = nil
        dialClient = nil
        hostListener = nil
        server = nil
        hub = nil
        try? FileManager.default.removeItem(atPath: dir)
    }

    private static let snapshot = AXSnapshot(
        screen: .init(width: 720, height: 450, scale: 2),
        app: .init(bundleID: "com.apple.TextEdit", name: "TextEdit"),
        elements: [AXElementSnapshot(role: "AXWindow", title: "Untitled", position: [10, 20], size: [300, 200], focused: true,
                                     children: [AXElementSnapshot(role: "AXButton", title: "Save", position: [20, 30], size: [40, 10])])]
    )

    /// Starts the agent's server (and, with `withHelper`, the hub and a helper) and returns a guest to play against.
    private func startGuest(withHelper: Bool, transport: Transport = .listen) throws -> Conformance.StreamGuest {
        let tag = UUID().uuidString.prefix(8)
        agentPath = "/tmp/dlconf-\(tag).sock"
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("dlconf-\(tag)").path
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        var hub: SessionHelperHub?
        if withHelper {
            let hubPath = "/tmp/dlconfh-\(tag).sock"
            let h = SessionHelperHub(listener: try SocketListener.unix(path: hubPath, mode: 0o666), policy: { $0 == getuid() })
            h.start()
            self.hub = h
            hub = h
            let helper = SessionHelper(
                connect: { try SocketConnection.connectUnix(path: hubPath) }, execCwd: dir,
                apps: FakeAppController(installed: [:]), desktop: FakeDesktop(),
                uiTree: FixtureUITreeSource(Self.snapshot), offerPollInterval: 0.05)
            helper.start(retry: 0.05, refusedRetry: 0.05)
            self.helper = helper
            XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5), "the helper did not connect")
        }
        switch transport {
        case .listen:
            let server = AgentServer(listener: try SocketListener.unix(path: agentPath),
                                     registry: AgentServer.defaultRegistry(relay: hub),
                                     tokens: StaticTokenSource(Self.token),
                                     info: AgentInfo(osVersion: "15.2"))
            hub?.onChange = { [server] in server.capabilitiesChanged() }
            server.start()
            self.server = server
            let path = agentPath
            return Conformance.StreamGuest(token: Self.token, tmp: dir, connect: { try SocketConnection.connectUnix(path: path) })
        case .dialOut:
            // The emulator's side: a loopback TCP listener the agent dials. Each vector is a fresh connection, so
            // the agent redials after each one; a clock that does not wait keeps that quick (the schedule itself is
            // tested in DialOutTests).
            let listener = try SocketListener.loopbackTCP(port: 0)
            hostListener = listener
            let port = try XCTUnwrap(listener.boundPort)
            let server = AgentServer(listener: IdleListener(),
                                     registry: AgentServer.defaultRegistry(relay: hub),
                                     tokens: StaticTokenSource(Self.token),
                                     info: AgentInfo(osVersion: "15.2"))
            hub?.onChange = { [server] in server.capabilitiesChanged() }
            server.start()
            self.server = server
            let client = DialOutClient(server: server, target: { .target(DialTarget(address: "127.0.0.1", port: port)) },
                                       clock: ManualClock(auto: true))
            client.start()
            dialClient = client
            return Conformance.StreamGuest(token: Self.token, tmp: dir, connect: {
                // Not accepted in time (the agent never dialed): the listener is closed by the watchdog and this throws.
                let watchdog = DispatchWorkItem { listener.closeListener() }
                DispatchQueue.global().asyncAfter(deadline: .now() + 20, execute: watchdog)
                defer { watchdog.cancel() }
                return try XCTUnwrap(listener.acceptConnection() as? SocketConnection)
            })
        }
    }

    /// Plays every vector, prints the counts and fails once per vector that does not pass. Only vectors of another
    /// transport (http) or whose `requires` the guest does not meet may be skipped.
    private func play(_ profile: String, withHelper: Bool, transport: Transport = .listen) throws {
        let guest = try startGuest(withHelper: withHelper, transport: transport)
        let vectors = try Conformance.loadVectors()
        var passed = 0
        var failed = 0
        var skips: [String: [String]] = [:]
        for vector in vectors {
            do {
                switch try Conformance.runStream(vector, guest: guest) {
                case .passed: passed += 1
                case .skipped(let why): skips[why, default: []].append(vector.name)
                }
            } catch {
                failed += 1
                XCTFail("\(error)")
            }
        }
        let skipped = skips.values.reduce(0) { $0 + $1.count }
        print("conformance [\(profile), \(transport.rawValue)]: \(vectors.count) vectors, \(passed) played and passed, \(failed) failed, \(skipped) skipped")
        for (why, names) in skips.sorted(by: { $0.key < $1.key }) {
            print("  skipped \(names.count) (\(why)): \(names.joined(separator: ", "))")
        }
        XCTAssertEqual(passed + failed + skipped, vectors.count)
        // The only reasons to skip: another transport (http), or a `requires` the profile does not meet.
        for why in skips.keys {
            XCTAssertTrue(why == "transport http" || why.hasPrefix("needs "), "unexpected skip reason: \(why)")
        }
        // Every skipped vector of a transport this agent speaks has a `requires`, which is what justified the skip.
        let gated = Set(vectors.filter { $0.data["requires"] != nil }.map(\.name))
        for (why, names) in skips where why.hasPrefix("needs ") {
            XCTAssertTrue(Set(names).isSubset(of: gated), "skipped without a requires: \(names)")
        }
        XCTAssertGreaterThan(passed, 50, "the vectors that apply to every guest alone are more than that")
    }

    func testWithoutTheHelper() throws {
        try play("without helper", withHelper: false)
    }

    func testWithTheHelper() throws {
        try play("with helper", withHelper: true)
    }

    func testWithoutTheHelperOverDialOut() throws {
        try play("without helper", withHelper: false, transport: .dialOut)
    }

    func testWithTheHelperOverDialOut() throws {
        try play("with helper", withHelper: true, transport: .dialOut)
    }

    func testTheHelperProfileListsEveryMacOSMethodTheAgentCanServe() throws {
        let guest = try startGuest(withHelper: true)
        let caps = try Conformance.probeCapabilities(guest)
        XCTAssertTrue(caps.isSuperset(of: ["exec", "push_file", "pull_file", "install_app", "list_apps", "launch_app",
                                           "terminate_app", "ui_tree", "open_url", "clipboard_get", "clipboard_set",
                                           "set_display_size"]), "\(caps.sorted())")
    }

    // MARK: the runner's own checks

    private func m(_ matcher: String, _ value: String) -> Bool {
        Conformance.match(JSONValue(json: matcher), JSONValue(json: value), versionDir: Conformance.root.appendingPathComponent("v1")) == nil
    }

    func testMatchers() {
        XCTAssertTrue(m(#"{"id":1,"result":{"ok":true}}"#, #"{"id":1,"result":{"ok":true,"extra":2}}"#))
        XCTAssertFalse(m(#"{"id":1}"#, #"{"id":2}"#))
        XCTAssertFalse(m("1", "true"), "JSON types are kept apart")
        XCTAssertFalse(m("true", "1"))
        XCTAssertFalse(m(#"{"id":null}"#, "{}"), "a null matcher needs the key present")
        XCTAssertTrue(m(#"{"id":null}"#, #"{"id":null}"#))
        XCTAssertTrue(m(#"{"k":{"$absent":true}}"#, "{}"))
        XCTAssertFalse(m(#"{"k":{"$absent":true}}"#, #"{"k":null}"#))
        XCTAssertFalse(m(#"{"$type":"integer"}"#, "1.5"))
        XCTAssertFalse(m(#"{"$type":"integer"}"#, "true"))
        XCTAssertTrue(m(#"{"$type":["string","null"]}"#, "null"))
        XCTAssertFalse(m(#"{"$excludes_text":"secret"}"#, #""has secret inside""#))
        XCTAssertFalse(m(#"{"$base64_len":{"min":3,"max":3}}"#, #""AAA=""#))
        XCTAssertTrue(m(#"{"$base64_len":{"min":2,"max":2}}"#, #""AAA=""#))
        XCTAssertFalse(m(#"{"$len":{"max":1}}"#, "[1,2]"))
        XCTAssertFalse(m(#"{"$one_of":["a","b"]}"#, #""c""#))
        XCTAssertFalse(m(#"{"$eq":{"a":1}}"#, #"{"a":1,"b":2}"#))
        XCTAssertFalse(m(#"{"$not":{"$any":true}}"#, "1"))
        XCTAssertFalse(m(#"{"$each":{"$type":"string"}}"#, #"["a",1]"#))
        XCTAssertFalse(m(#"{"$frobnicate":1}"#, "1"), "an unknown operator fails")
    }

    func testEveryResponseChecks() {
        func rejects(_ s: String) -> Bool {
            (try? Conformance.checkResponse(Data(s.utf8), token: Self.token)) == nil
        }
        XCTAssertFalse(rejects(#"{"id":1,"result":{}}"#))
        XCTAssertTrue(rejects(#"{"id":1,"result":{},"error":{"code":"x","message":"y"}}"#))
        XCTAssertTrue(rejects(#"{"id":null,"result":{}}"#))
        XCTAssertTrue(rejects(#"{"id":"1","result":{}}"#))
        XCTAssertTrue(rejects(#"{"id":1,"error":{"code":"x"}}"#))
        XCTAssertTrue(rejects(#"{"id":1,"result":{"t":"\#(Self.token)"}}"#), "the token never appears")
    }

    func testTheVectorsAreTheDocumentedFormat() throws {
        let vectors = try Conformance.loadVectors()
        XCTAssertGreaterThan(vectors.count, 100)
        XCTAssertTrue(Set(vectors.map(\.transport)).isSubset(of: ["vsock-lines", "http", "both"]))
    }
}
