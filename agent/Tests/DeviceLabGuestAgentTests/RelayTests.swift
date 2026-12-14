import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

private let token = "relay-token-0123456789"
/// What the daemon serves itself, helper or not.
private let base: [JSONValue] = ["health", "pull_file", "push_file", "install_app", "list_apps"].map { JSONValue.string($0) }

/// Which uid the hub accepts as "the console user"; tests flip it.
private final class AllowedUID: @unchecked Sendable {
    private let lock = NSLock()
    private var uid: UInt32?
    init(_ uid: UInt32?) { self.uid = uid }
    var value: UInt32? {
        get { lock.lock(); defer { lock.unlock() }; return uid }
        set { lock.lock(); uid = newValue; lock.unlock() }
    }
}

/// The two-process design end to end: a fake host talks to the real daemon
/// (server + hub) over a Unix socket standing in for vsock, and a real
/// session helper connects to the hub's Unix socket.
final class RelayTests: XCTestCase {
    private var server: AgentServer?
    private var hub: SessionHelperHub?
    private var helper: SessionHelper?
    private var agentPath = ""
    private var hubPath = ""
    private var dir = ""
    private let allowed = AllowedUID(getuid())
    /// Signalled each time the hub has told the server that the helper came
    /// or went (after `capabilitiesChanged()` has run), so a test can wait for
    /// that instead of sleeping.
    private let changed = DispatchSemaphore(value: 0)

    override func setUpWithError() throws {
        let tag = UUID().uuidString.prefix(8)
        agentPath = "/tmp/dlra-\(tag).sock"
        hubPath = "/tmp/dlrh-\(tag).sock"
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("dlrelay-\(tag)").path
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let allowed = self.allowed
        let hub = SessionHelperHub(listener: try SocketListener.unix(path: hubPath, mode: 0o666),
                                   policy: { uid in uid == allowed.value })
        hub.start()
        self.hub = hub
        let server = AgentServer(listener: try SocketListener.unix(path: agentPath),
                                 registry: AgentServer.defaultRegistry(relay: hub),
                                 tokens: StaticTokenSource(token))
        let changed = self.changed
        hub.onChange = { [server] in
            server.capabilitiesChanged()
            changed.signal()
        }
        server.start()
        self.server = server
    }

    override func tearDown() {
        helper?.stop()
        server?.stop()
        hub?.stop()
        try? FileManager.default.removeItem(atPath: dir)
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

    @discardableResult
    private func startHelper(uiTree: UITreeSource? = nil) throws -> SessionHelper {
        let path = hubPath
        let helper = SessionHelper(connect: { try SocketConnection.connectUnix(path: path) }, execCwd: dir,
                                   apps: nil, desktop: nil, uiTree: uiTree, offerPollInterval: 0.05)
        helper.start(retry: 0.05, refusedRetry: 0.05)
        self.helper = helper
        let connected = try XCTUnwrap(hub).waitForHelper(timeout: 5)
        XCTAssertTrue(connected, "helper did not connect")
        return helper
    }

    // MARK: presence and absence

    func testWithoutHelperExecIsNotAdvertisedAndUnsupported() throws {
        XCTAssertEqual(try capabilities(), .array(base))
        let h = try host()
        let reply = try h.call("exec", ["argv": .array([.string("true")])])
        XCTAssertEqual(reply["error"]?["code"], .string("unsupported"))
        XCTAssertTrue(reply["error"]?["message"]?.stringValue?.contains("not connected") ?? false)
        let health = try h.call("health")["result"]
        XCTAssertEqual(health?["ok"], .bool(true))
        XCTAssertEqual(health?["session_helper"], .bool(false))
        XCTAssertNotNil(health?["message"]?.stringValue)
    }

    func testHelperConnectingAddsCapabilitiesAndLeavingRemovesThem() throws {
        let helper = try startHelper()
        XCTAssertEqual(try capabilities(), .array(base + [.string("exec")]))
        let h = try host()
        XCTAssertEqual(try h.call("health")["result"]?["session_helper"], .bool(true))

        helper.stop()
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(connected: false, timeout: 5))
        XCTAssertEqual(try capabilities(), .array(base))
    }

    func testCapabilityChangeClosesIdleConnections() throws {
        let before = try host() // hello without exec
        try startHelper()
        // The set changed: the idle connection is closed so the host re-reads it.
        XCTAssertTrue(before.isClosedByPeer())
        let after = try host()
        XCTAssertEqual(try after.call("exec", ["argv": .array([.string("true")])])["result"]?["exit_code"], .int(0))

        helper?.stop()
        XCTAssertTrue(after.isClosedByPeer())
    }

    func testCapabilityChangeWaitsForAnUnfinishedUpload() throws {
        let h = try host()
        let path = dir + "/during-change"
        _ = try h.call("push_file", ["path": .string(path), "offset": .int(0), "data_b64": .string("YWI="), "final": .bool(false)])
        try startHelper()
        // The server has been told the set changed and kept the connection.
        XCTAssertEqual(changed.wait(timeout: .now() + 10), .success)
        // Still open: the upload finishes, then the connection is closed after that answer.
        let done = try h.call("push_file", ["path": .string(path), "offset": .int(2), "data_b64": .string("Yw=="), "final": .bool(true)])
        XCTAssertEqual(done["result"]?["size"], .int(3))
        XCTAssertTrue(h.isClosedByPeer())
        XCTAssertEqual(try String(contentsOfFile: path, encoding: .utf8), "abc")
    }

    func testHelperOfAnotherUserIsRefused() throws {
        allowed.value = getuid() &+ 4242
        let path = hubPath
        let helper = SessionHelper(connect: { try SocketConnection.connectUnix(path: path) }, apps: nil, desktop: nil, uiTree: nil)
        guard case .refused(let why) = helper.runOnce() else {
            return XCTFail("expected a refusal")
        }
        XCTAssertTrue(why.contains("console user"), why)
        XCTAssertFalse(try XCTUnwrap(hub).isHelperConnected)
        XCTAssertEqual(try capabilities(), .array(base))
    }

    func testRefusalBeforeTheRegisterIsWrittenIsStillARefusal() throws {
        // The hub checks the peer before it reads `register`, so it can
        // refuse and hang up before the helper has written it; the helper's
        // write then fails. It must still read and report the refusal (it
        // used to report a plain disconnect, which made
        // testHelperOfAnotherUserIsRefused flaky). A stand-in daemon makes
        // that order certain.
        let path = "/tmp/dlrr-\(UUID().uuidString.prefix(8)).sock"
        let listener = try SocketListener.unix(path: path, mode: 0o666)
        defer { listener.closeListener() }
        let hungUp = DispatchSemaphore(value: 0)
        let daemon = Thread {
            guard let c = try? listener.acceptConnection() else { return }
            let refusal = Response.error(id: 0, ProtocolError(.unauthorized, "uid 1 is not the console user"))
            _ = c.sendAll(LineFramer.frame(refusal))
            c.closeConnection()
            hungUp.signal()
        }
        daemon.start()
        let helper = SessionHelper(connect: {
            let c = try SocketConnection.connectUnix(path: path)
            // Hand the connection over only once the daemon has hung up.
            _ = hungUp.wait(timeout: .now() + 10)
            return c
        }, execCwd: dir, apps: nil, desktop: nil, uiTree: nil)
        guard case .refused(let why) = helper.runOnce() else {
            return XCTFail("expected a refusal")
        }
        XCTAssertTrue(why.contains("console user"), why)
    }

    func testHelperIsDroppedWhenItsUserLeavesTheConsole() throws {
        try startHelper()
        let h = try host()
        allowed.value = nil // fast user switch: someone else is at the console
        XCTAssertEqual(try capabilities(), .array(base))
        // Dropping the helper changed the set: the idle connection is closed.
        XCTAssertTrue(h.isClosedByPeer())
        helper?.stop()
    }

    func testPeerIsCheckedBeforeRegistration() throws {
        // Without a register message the hub never makes the peer the helper.
        let raw = try SocketConnection.connectUnix(path: hubPath)
        defer { raw.closeConnection() }
        Thread.sleep(forTimeInterval: 0.1)
        XCTAssertFalse(try XCTUnwrap(hub).isHelperConnected)
    }

    // MARK: exec through the relay

    func testExecThroughTheRelay() throws {
        try startHelper()
        let h = try host()
        let ok = try h.call("exec", ["argv": .array(["sh", "-c", "printf hi; exit 0"].map { JSONValue.string($0) })])
        XCTAssertEqual(ok["result"]?["exit_code"], .int(0))
        XCTAssertEqual(ok["result"]?["stdout"], .string("hi"))

        let bad = try h.call("exec", ["argv": .array(["sh", "-c", "exit 7"].map { JSONValue.string($0) })])
        XCTAssertEqual(bad["result"]?["exit_code"], .int(7))

        let binary = try h.call("exec", ["argv": .array(["sh", "-c", "printf '\\377'"].map { JSONValue.string($0) })])
        XCTAssertEqual(binary["result"]?["stdout_b64"], .string("/w=="))

        let cwd = try h.call("exec", ["argv": .array(["sh", "-c", "pwd -P"].map { JSONValue.string($0) })])
        XCTAssertEqual(cwd["result"]?["stdout"], .string(realPath(dir) + "\n"))

        let missing = try h.call("exec", ["argv": .array([.string("no-such-program-devicelab")])])
        XCTAssertEqual(missing["error"]?["code"], .string("failed"))

        let timeout = try h.call("exec", ["argv": .array(["sleep", "10"].map { JSONValue.string($0) }), "timeout_s": .double(0.3)])
        XCTAssertEqual(timeout["error"]?["code"], .string("timeout"))

        let params = try h.call("exec", ["argv": .string("ls")])
        XCTAssertEqual(params["error"]?["code"], .string("bad_params"))
    }

    func testLongExecDoesNotHoldUpOtherCalls() throws {
        try startHelper()
        let h = try host()
        let exec = JSONValue.object(["id": .int(10), "method": .string("exec"),
                                     "params": .object(["argv": .array(["sleep", "1"].map { JSONValue.string($0) })])])
        let health = JSONValue.object(["id": .int(11), "method": .string("health"), "params": .object([:])])
        h.sendRaw(String(decoding: LineFramer.frame(exec) + LineFramer.frame(health), as: UTF8.self))
        let first = try h.readMessage()
        XCTAssertEqual(first["id"], .int(11), "health should be answered while exec runs")
        let second = try h.readMessage()
        XCTAssertEqual(second["id"], .int(10))
        XCTAssertEqual(second["result"]?["exit_code"], .int(0))
    }

    // MARK: ui_tree through the relay

    private static let snapshot = AXSnapshot(
        screen: .init(width: 720, height: 450, scale: 2),
        app: .init(bundleID: "com.apple.TextEdit", name: "TextEdit"),
        elements: [AXElementSnapshot(role: "AXWindow", title: "Untitled", position: [10, 20], size: [300, 200], focused: true,
                                     children: [AXElementSnapshot(role: "AXButton", title: "Save", position: [20, 30], size: [40, 10])])]
    )
    private static let noPermission = "the Accessibility permission is not granted to devicelab-guest-session"

    func testUITreeThroughTheRelay() throws {
        try startHelper(uiTree: FixtureUITreeSource(Self.snapshot))
        XCTAssertEqual(try capabilities(), .array(base + [.string("exec"), .string("ui_tree")]))
        let h = try host()
        let tree = try XCTUnwrap(try h.call("ui_tree")["result"])
        XCTAssertEqual(tree, UITree.unified(Self.snapshot))
        XCTAssertEqual(tree["screen"], .object(["w": .int(1440), "h": .int(900)]))
        XCTAssertEqual(tree["app"], .string("com.apple.TextEdit"))
        XCTAssertEqual(tree["title"], .string("Untitled"))

        let capped = try h.call("ui_tree", ["max_nodes": .int(2)])["result"]
        XCTAssertEqual(capped?["truncated"], .bool(true))
        let bad = try h.call("ui_tree", ["max_nodes": .int(-1)])
        XCTAssertEqual(bad["error"]?["code"], .string("bad_params"))
        let other = try h.call("ui_tree", ["bundle_id": .string("com.example.NotRunning")])
        XCTAssertEqual(other["error"]?["code"], .string("failed"))
        let named = try h.call("ui_tree", ["bundle_id": .string("com.apple.TextEdit")])
        XCTAssertEqual(named["result"]?["app"], .string("com.apple.TextEdit"))

        let health = try h.call("health")["result"]
        XCTAssertEqual(health?["ok"], .bool(true))
        XCTAssertNil(health?["message"])
        XCTAssertNil(health?["unavailable"])
    }

    func testWithoutAccessibilityUITreeIsNotAdvertisedAndHealthSaysWhy() throws {
        try startHelper(uiTree: FixtureUITreeSource(Self.snapshot, unavailable: Self.noPermission))
        XCTAssertEqual(try capabilities(), .array(base + [.string("exec")]))
        let h = try host()
        let reply = try h.call("ui_tree")
        XCTAssertEqual(reply["error"]?["code"], .string("unsupported"))
        XCTAssertEqual(reply["error"]?["message"], .string(Self.noPermission))
        let health = try h.call("health")["result"]
        // A fixable configuration problem: the protocol's ok false.
        XCTAssertEqual(health?["ok"], .bool(false))
        XCTAssertEqual(health?["session_helper"], .bool(true))
        XCTAssertTrue(health?["message"]?.stringValue?.contains("Accessibility") ?? false)
        XCTAssertEqual(health?["unavailable"], .object(["ui_tree": .string(Self.noPermission)]))
        // exec is unaffected.
        XCTAssertEqual(try h.call("exec", ["argv": .array([.string("true")])])["result"]?["exit_code"], .int(0))
    }

    func testGrantingAndRevokingAccessibilityRefreshesCapabilities() throws {
        let source = FixtureUITreeSource(Self.snapshot, unavailable: Self.noPermission)
        try startHelper(uiTree: source)
        let before = try host()
        source.reason = nil // the user switched the helper on in System Settings
        // The helper registers again; the stale host connection is closed.
        XCTAssertTrue(before.isClosedByPeer())
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5))
        var caps = try capabilities()
        for _ in 0..<100 where caps != .array(base + [.string("exec"), .string("ui_tree")]) {
            Thread.sleep(forTimeInterval: 0.05)
            caps = try capabilities()
        }
        XCTAssertEqual(caps, .array(base + [.string("exec"), .string("ui_tree")]))

        let after = try host()
        XCTAssertNotNil(try after.call("ui_tree")["result"])
        source.reason = Self.noPermission // revoked
        XCTAssertTrue(after.isClosedByPeer())
    }

    func testLongExecDoesNotHoldUpUITree() throws {
        try startHelper(uiTree: FixtureUITreeSource(Self.snapshot))
        let h = try host()
        let exec = JSONValue.object(["id": .int(20), "method": .string("exec"),
                                     "params": .object(["argv": .array(["sleep", "1"].map { JSONValue.string($0) })])])
        let tree = JSONValue.object(["id": .int(21), "method": .string("ui_tree"), "params": .object([:])])
        h.sendRaw(String(decoding: LineFramer.frame(exec) + LineFramer.frame(tree), as: UTF8.self))
        let first = try h.readMessage()
        XCTAssertEqual(first["id"], .int(21), "ui_tree should be answered while exec runs")
        XCTAssertNotNil(first["result"]?["nodes"])
        XCTAssertEqual(try h.readMessage()["id"], .int(20))
    }

    // MARK: files (served by the daemon, helper or not)

    func testPushAndPullWithoutTheHelper() throws {
        let h = try host()
        let path = dir + "/pushed.bin"
        let payload = Data((0..<3000).map { UInt8($0 % 251) })
        var offset = 0
        // 1 KiB chunks, in order, pipelined without waiting: order must hold.
        var lines = Data()
        var id = 100
        while offset < payload.count {
            let chunk = payload[offset..<min(offset + 1024, payload.count)]
            let final = offset + chunk.count == payload.count
            lines += LineFramer.frame(.object([
                "id": .int(id), "method": .string("push_file"),
                "params": .object([
                    "path": .string(path), "offset": .int(offset),
                    "data_b64": .string(Data(chunk).base64EncodedString()), "final": .bool(final),
                ]),
            ]))
            offset += chunk.count
            id += 1
        }
        h.sendRaw(String(decoding: lines, as: UTF8.self))
        var last: JSONValue?
        for expected in 100..<id {
            let reply = try h.readMessage()
            XCTAssertEqual(reply["id"], .int(expected))
            XCTAssertNil(reply["error"], "\(reply)")
            last = reply
        }
        XCTAssertEqual(last?["result"]?["size"], .int(payload.count))
        XCTAssertEqual(try Data(contentsOf: URL(fileURLWithPath: path)), payload)

        var pulled = Data()
        while true {
            let r = try h.call("pull_file", ["path": .string(path), "offset": .int(pulled.count), "length": .int(2048)])
            pulled += try XCTUnwrap(Data(base64Encoded: try XCTUnwrap(r["result"]?["data_b64"]?.stringValue)))
            if r["result"]?["eof"] == .bool(true) { break }
        }
        XCTAssertEqual(pulled, payload)

        let wrong = try h.call("push_file", ["path": .string(path), "offset": .int(5), "data_b64": .string(""), "final": .bool(true)])
        XCTAssertEqual(wrong["error"]?["code"], .string("bad_params"))
        let relative = try h.call("pull_file", ["path": .string("x"), "offset": .int(0), "length": .int(1)])
        XCTAssertEqual(relative["error"]?["code"], .string("bad_params"))
    }

    func testHostDisconnectDiscardsItsUnfinishedUpload() throws {
        let path = dir + "/abandoned"
        do {
            let h = try host()
            let r = try h.call("push_file", ["path": .string(path), "offset": .int(0), "data_b64": .string("YWJj"), "final": .bool(false)])
            XCTAssertEqual(r["result"]?["size"], .int(3))
            XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: dir).count, 1)
            h.connection.closeConnection()
        }
        // The server notices the hang-up on its own thread: poll for the
        // outcome, with a deadline far beyond the usual few milliseconds.
        var clean = false
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            if (try FileManager.default.contentsOfDirectory(atPath: dir)).isEmpty { clean = true; break }
            Thread.sleep(forTimeInterval: 0.02)
        }
        XCTAssertTrue(clean, "the temporary upload file was left behind")
        XCTAssertFalse(FileManager.default.fileExists(atPath: path))
        // A new connection cannot continue it.
        let h2 = try host()
        let r = try h2.call("push_file", ["path": .string(path), "offset": .int(3), "data_b64": .string("ZA=="), "final": .bool(true)])
        XCTAssertEqual(r["error"]?["code"], .string("bad_params"))
    }

    // MARK: helper failures

    func testHelperDyingMidCallFailsTheCall() throws {
        // A fake helper that registers, then hangs up on the first request.
        let raw = try SocketConnection.connectUnix(path: hubPath)
        let register = JSONValue.object(["id": .int(0), "method": .string("register"),
                                         "params": .object(["version": .string("t"), "methods": .array([.string("exec")])])])
        XCTAssertTrue(raw.sendAll(LineFramer.frame(register)))
        let fake = FakeHost(connection: raw)
        XCTAssertEqual(try fake.readMessage()["result"]?["ok"], .bool(true))
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5))
        // Only what the helper registered is advertised.
        XCTAssertEqual(try capabilities(), .array(base + [.string("exec")]))
        let killer = Thread {
            // Skip notifications (session_closed from the capabilities check).
            var request = try? fake.readMessage()
            while let r = request, r["id"] == nil { request = try? fake.readMessage() }
            XCTAssertEqual(request?["method"], .string("exec"))
            XCTAssertNotNil(request?["session"]?.intValue)
            raw.closeConnection()
        }
        killer.start()
        let h = try host()
        let reply = try h.call("exec", ["argv": .array([.string("true")])])
        XCTAssertEqual(reply["error"]?["code"], .string("failed"))
    }

    func testNewestHelperReplacesThePrevious() throws {
        // The first helper is a bare registration that does not reconnect
        // (a real one would come back after being replaced, and replace the
        // second in turn, possibly in the middle of the exec below).
        let first = try SocketConnection.connectUnix(path: hubPath)
        let register = JSONValue.object(["id": .int(0), "method": .string("register"),
                                         "params": .object(["version": .string("t"), "methods": .array([.string("exec")])])])
        XCTAssertTrue(first.sendAll(LineFramer.frame(register)))
        let firstPeer = FakeHost(connection: first)
        XCTAssertEqual(try firstPeer.readMessage()["result"]?["ok"], .bool(true))
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5))

        let path = hubPath
        let second = SessionHelper(connect: { try SocketConnection.connectUnix(path: path) }, execCwd: dir, apps: nil, desktop: nil, uiTree: nil)
        let thread = Thread { _ = second.runOnce() }
        thread.start()
        defer { second.stop() }
        // The hub hangs up on the first helper once the second has registered.
        XCTAssertTrue(firstPeer.isClosedByPeer())
        XCTAssertTrue(try XCTUnwrap(hub).waitForHelper(timeout: 5))
        let h = try host()
        let reply = try h.call("exec", ["argv": .array([.string("true")])])
        XCTAssertEqual(reply["result"]?["exit_code"], .int(0))
    }
}
