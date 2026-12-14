import DeviceLabGuestAgent
import Foundation
import XCTest

/// A clock the test drives: every wait is recorded and blocks until the test lets it end (`release()`), or, in
/// `auto` mode, ends at once. Time moves only when a wait ends or the test calls `jump`.
final class ManualClock: DialClock, @unchecked Sendable {
    private let lock = NSLock()
    private var time: TimeInterval = 1000
    private var recorded: [TimeInterval] = []
    private var isCancelled = false
    private let gate = DispatchSemaphore(value: 0)
    private let started = DispatchSemaphore(value: 0)
    private let auto: Bool

    init(auto: Bool = false) { self.auto = auto }

    var sleeps: [TimeInterval] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    func now() -> TimeInterval {
        lock.lock()
        defer { lock.unlock() }
        return time
    }

    func jump(_ seconds: TimeInterval) {
        lock.lock()
        time += seconds
        lock.unlock()
    }

    func sleep(_ seconds: TimeInterval) -> Bool {
        lock.lock()
        if isCancelled {
            lock.unlock()
            return false
        }
        recorded.append(seconds)
        lock.unlock()
        started.signal()
        if !auto { gate.wait() }
        lock.lock()
        time += seconds
        let cancelled = isCancelled
        lock.unlock()
        return !cancelled
    }

    func cancel() {
        lock.lock()
        isCancelled = true
        lock.unlock()
        gate.signal()
    }

    /// Blocks until the loop has started its `n`th wait (a failure, not a hang, if it never does).
    func waitForSleep(_ n: Int, file: StaticString = #filePath, line: UInt = #line) {
        while sleeps.count < n {
            if started.wait(timeout: .now() + 10) == .timedOut {
                XCTFail("the dial-out loop did not reach wait \(n); waits so far: \(sleeps)", file: file, line: line)
                return
            }
        }
    }

    /// Lets the wait in progress end.
    func release() { gate.signal() }
}

/// A dialer that fails, or hands out scripted connections, without any network.
final class ScriptedDialer: Dialer, @unchecked Sendable {
    private let lock = NSLock()
    private var script: [() throws -> Connection]
    private(set) var targets: [DialTarget] = []

    init(_ script: [() throws -> Connection]) { self.script = script }

    func connect(to target: DialTarget, cancelled: @escaping @Sendable () -> Bool) throws -> Connection {
        lock.lock()
        targets.append(target)
        let next = script.isEmpty ? { throw TransportError(message: "refused") } : script.removeFirst()
        lock.unlock()
        return try next()
    }
}

/// A connection whose peer hangs up at once, after `lifetime` seconds of the clock.
final class HangUpConnection: Connection {
    private let clock: ManualClock
    private let lifetime: TimeInterval
    init(clock: ManualClock, lifetime: TimeInterval) {
        self.clock = clock
        self.lifetime = lifetime
    }
    func receive(into buffer: inout [UInt8]) -> Int {
        clock.jump(lifetime)
        return 0
    }
    func sendAll(_ data: Data) -> Bool { true }
    func closeConnection() {}
}

final class DialOutTests: XCTestCase {
    private static let token = "dialout-token-0123456789abcdef"

    private var server: AgentServer?
    private var client: DialOutClient?
    private var host: SocketListener?
    private var watchdog: DispatchWorkItem?

    override func tearDown() {
        watchdog?.cancel()
        client?.stop()
        server?.stop()
        host?.closeListener()
        client = nil
        server = nil
        host = nil
    }

    /// The stand-in for the emulator: a loopback TCP listener the agent dials.
    private func startHost() throws -> SocketListener {
        let listener = try SocketListener.loopbackTCP(port: 0)
        host = listener
        // A test that never sees the agent dial fails instead of hanging.
        let item = DispatchWorkItem { listener.closeListener() }
        watchdog = item
        DispatchQueue.global().asyncAfter(deadline: .now() + 30, execute: item)
        return listener
    }

    private func makeServer(info: AgentInfo = AgentInfo()) -> AgentServer {
        let s = AgentServer(listener: IdleListener(), registry: AgentServer.defaultRegistry(),
                            tokens: StaticTokenSource(Self.token), info: info)
        server = s
        return s
    }

    private func startClient(_ server: AgentServer, target: @escaping @Sendable () -> DialConfigFile.Reading,
                             dialer: Dialer = TCPDialer(timeout: 5), clock: DialClock, backoff: DialBackoff = noJitter,
                             random: @escaping @Sendable () -> Double = { 0.5 }) -> DialOutClient {
        let c = DialOutClient(server: server, target: target, dialer: dialer, clock: clock, backoff: backoff, random: random)
        client = c
        c.start()
        return c
    }

    private static let noJitter = DialBackoff(initial: 1, maximum: 15, factor: 2, stableAfter: 30, jitter: 0)

    private func accept(_ listener: SocketListener) throws -> FakeHost {
        FakeHost(connection: try XCTUnwrap(listener.acceptConnection() as? SocketConnection))
    }

    private func dialing(_ listener: SocketListener) -> @Sendable () -> DialConfigFile.Reading {
        let port = listener.boundPort ?? 0
        return { .target(DialTarget(address: "127.0.0.1", port: port)) }
    }

    // MARK: connecting

    func testTheAgentDialsOutAndServesTheProtocolOnThatConnection() throws {
        let listener = try startHost()
        let clock = ManualClock()
        _ = startClient(makeServer(), target: dialing(listener), clock: clock)
        let host = try accept(listener)
        // The agent says nothing until the host speaks: it never sends its token or a greeting.
        var spoke = false
        var buffer = [UInt8](repeating: 0, count: 16)
        var tv = timeval(tv_sec: 0, tv_usec: 200_000)
        _ = setsockopt(host.connection.fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        if host.connection.receive(into: &buffer) > 0 { spoke = true }
        XCTAssertFalse(spoke, "the agent must wait for the host's hello")
        tv = timeval(tv_sec: 20, tv_usec: 0)
        _ = setsockopt(host.connection.fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        let reply = try host.hello(token: Self.token)
        XCTAssertNotNil(reply["result"]?["capabilities"])
        XCTAssertEqual(try host.call("health")["result"]?["ok"], .bool(true))
        XCTAssertEqual(clock.sleeps, [], "a connection that holds needs no wait")
    }

    func testNothingIsServedBeforeHello() throws {
        let listener = try startHost()
        _ = startClient(makeServer(), target: dialing(listener), clock: ManualClock())
        let host = try accept(listener)
        let reply = try host.call("health")
        XCTAssertEqual(reply["error"]?["code"]?.stringValue, "unauthorized")
    }

    func testAWrongTokenIsRefusedThenTheAgentDialsAgain() throws {
        let listener = try startHost()
        let clock = ManualClock()
        _ = startClient(makeServer(), target: dialing(listener), clock: clock)
        let first = try accept(listener)
        let refusal = try first.hello(token: "not-the-token")
        XCTAssertEqual(refusal["error"]?["code"]?.stringValue, "unauthorized")
        XCTAssertFalse(String(decoding: refusal.serialized(), as: UTF8.self).contains(Self.token))
        XCTAssertTrue(first.isClosedByPeer(), "a refused hello closes the connection")
        clock.waitForSleep(1)
        XCTAssertEqual(clock.sleeps, [1])
        clock.release()
        let second = try accept(listener)
        XCTAssertNotNil(try second.hello(token: Self.token)["result"])
    }

    func testItDialsAgainAfterTheHostDropsTheConnection() throws {
        let listener = try startHost()
        let clock = ManualClock()
        _ = startClient(makeServer(), target: dialing(listener), clock: clock)
        let first = try accept(listener)
        XCTAssertNotNil(try first.hello(token: Self.token)["result"])
        first.connection.closeConnection()
        clock.waitForSleep(1)
        XCTAssertEqual(clock.sleeps, [1], "a short connection waits the initial delay, never nothing")
        clock.release()
        let second = try accept(listener)
        XCTAssertNotNil(try second.hello(token: Self.token)["result"], "the new connection starts unauthenticated and authenticates itself")
        // A long-lived connection starts the schedule over.
        clock.jump(60)
        second.connection.closeConnection()
        clock.waitForSleep(2)
        XCTAssertEqual(clock.sleeps, [1, 1])
    }

    func testTheHostReplacesTheConnectionByClosingIt() throws {
        let listener = try startHost()
        let clock = ManualClock(auto: true)
        _ = startClient(makeServer(), target: dialing(listener), clock: clock)
        for _ in 0..<3 {
            let host = try accept(listener)
            XCTAssertNotNil(try host.hello(token: Self.token)["result"])
            host.connection.closeConnection()
        }
    }

    func testTheAgentHoldsOneConnectionAtATime() throws {
        let listener = try startHost()
        _ = startClient(makeServer(), target: dialing(listener), clock: ManualClock())
        let first = try accept(listener)
        XCTAssertNotNil(try first.hello(token: Self.token)["result"])
        // While the first is up the agent does not dial: the listener has nothing to accept.
        var pending = pollfd(fd: listener.fd, events: Int16(POLLIN), revents: 0)
        XCTAssertEqual(poll(&pending, 1, 300), 0)
    }

    func testBothTransportsServeAtTheSameTime() throws {
        let listener = try startHost()
        let path = "/tmp/dldial-\(UUID().uuidString.prefix(8)).sock"
        let unix = try SocketListener.unix(path: path)
        let s = AgentServer(listener: unix, registry: AgentServer.defaultRegistry(), tokens: StaticTokenSource(Self.token))
        server = s
        s.start()
        _ = startClient(s, target: dialing(listener), clock: ManualClock())
        let viaDial = try accept(listener)
        let viaListen = FakeHost(connection: try SocketConnection.connectUnix(path: path))
        XCTAssertNotNil(try viaDial.hello(token: Self.token)["result"])
        XCTAssertNotNil(try viaListen.hello(token: Self.token)["result"])
        XCTAssertEqual(try viaDial.call("health")["result"]?["ok"], .bool(true))
        XCTAssertEqual(try viaListen.call("health")["result"]?["ok"], .bool(true))
    }

    func testStopClosesTheLiveConnection() throws {
        let listener = try startHost()
        let c = startClient(makeServer(), target: dialing(listener), clock: ManualClock())
        let host = try accept(listener)
        XCTAssertNotNil(try host.hello(token: Self.token)["result"])
        c.stop()
        XCTAssertTrue(host.isClosedByPeer())
    }

    // MARK: the schedule, on a clock the test drives

    func testBackoffGrowsToItsCapAndHoldsThere() {
        let clock = ManualClock()
        let dialer = ScriptedDialer([])
        let c = startClient(makeServer(), target: { .target(DialTarget(address: "10.0.2.100", port: 7070)) },
                            dialer: dialer, clock: clock)
        for n in 1...7 {
            clock.waitForSleep(n)
            clock.release()
        }
        clock.waitForSleep(8)
        XCTAssertEqual(Array(clock.sleeps.prefix(8)), [1, 2, 4, 8, 15, 15, 15, 15])
        c.stop()
        XCTAssertTrue(dialer.targets.allSatisfy { $0 == DialTarget(address: "10.0.2.100", port: 7070) })
        XCTAssertGreaterThanOrEqual(dialer.targets.count, 8, "one attempt per wait, not more")
        XCTAssertLessThanOrEqual(dialer.targets.count, 9)
    }

    func testAHostThatAcceptsAndHangsUpAtOnceDoesNotMakeItSpin() {
        let clock = ManualClock(auto: true)
        let dialer = ScriptedDialer((0..<6).map { _ in { HangUpConnection(clock: clock, lifetime: 0) } })
        let c = startClient(makeServer(), target: { .target(DialTarget(address: "10.0.2.100", port: 7070)) },
                            dialer: dialer, clock: clock)
        clock.waitForSleep(8)
        c.stop()
        XCTAssertEqual(Array(clock.sleeps.prefix(8)), [1, 2, 4, 8, 15, 15, 15, 15], "every drop waits, and the waits grow")
    }

    func testALongConnectionStartsTheScheduleOver() {
        let clock = ManualClock(auto: true)
        let dialer = ScriptedDialer([
            { throw TransportError(message: "refused") },
            { throw TransportError(message: "refused") },
            { HangUpConnection(clock: clock, lifetime: 40) }, // lasted over stableAfter
            { HangUpConnection(clock: clock, lifetime: 1) },
        ])
        let c = startClient(makeServer(), target: { .target(DialTarget(address: "10.0.2.100", port: 7070)) },
                            dialer: dialer, clock: clock)
        clock.waitForSleep(5)
        c.stop()
        XCTAssertEqual(Array(clock.sleeps.prefix(5)), [1, 2, 1, 2, 4])
    }

    func testJitterSpreadsTheDelaysAroundTheSchedule() {
        for (r, factor) in [(0.0, 0.8), (0.5, 1.0), (1.0, 1.2)] {
            let clock = ManualClock(auto: true)
            let c = startClient(makeServer(), target: { .target(DialTarget(address: "10.0.2.100", port: 7070)) },
                                dialer: ScriptedDialer([]), clock: clock,
                                backoff: DialBackoff(initial: 1, maximum: 15, factor: 2, stableAfter: 30, jitter: 0.2),
                                random: { r })
            clock.waitForSleep(3)
            c.stop()
            let expected = [1, 2, 4].map { Double($0) * factor }
            for (got, want) in zip(clock.sleeps, expected) { XCTAssertEqual(got, want, accuracy: 1e-9) }
            client = nil
            server = nil
        }
    }

    func testWithNoConfigurationItDoesNotDialAndLooksAgainLater() {
        let clock = ManualClock()
        let dialer = ScriptedDialer([])
        let state = Locked<DialConfigFile.Reading>(.missing)
        let c = startClient(makeServer(), target: { state.value }, dialer: dialer, clock: clock)
        clock.waitForSleep(1)
        XCTAssertEqual(clock.sleeps, [15])
        XCTAssertTrue(dialer.targets.isEmpty)
        state.value = .invalid("nope")
        clock.release()
        clock.waitForSleep(2)
        XCTAssertTrue(dialer.targets.isEmpty, "an invalid file is not dialed")
        state.value = .target(DialTarget(address: "10.0.2.100", port: 7070))
        clock.release()
        clock.waitForSleep(3)
        XCTAssertEqual(dialer.targets, [DialTarget(address: "10.0.2.100", port: 7070)], "the file is read again before each attempt")
        c.stop()
    }

    func testStopEndsAWaitAtOnce() {
        let clock = ManualClock()
        let c = startClient(makeServer(), target: { .target(DialTarget(address: "10.0.2.100", port: 7070)) },
                            dialer: ScriptedDialer([]), clock: clock)
        clock.waitForSleep(1)
        c.stop() // returns only once the loop has ended
        XCTAssertEqual(clock.sleeps.count, 1)
    }

    func testTheSystemClockWaitsAndCancels() {
        let clock = SystemDialClock()
        let t0 = clock.now()
        XCTAssertTrue(clock.sleep(0.05))
        XCTAssertGreaterThanOrEqual(clock.now() - t0, 0.04)
        clock.cancel()
        XCTAssertFalse(clock.sleep(30), "a cancelled clock does not wait")
    }

    func testBackoffScheduleIsExponentialAndCapped() {
        let b = DialBackoff()
        XCTAssertEqual((0..<7).map { b.delay(forAttempt: $0) }, [1, 2, 4, 8, 15, 15, 15])
        XCTAssertEqual(b.delay(forAttempt: 10_000), 15)
        XCTAssertEqual(b.delay(forAttempt: -3), 1)
    }

    // MARK: the real connect

    func testConnectTCPRefusedIsAnErrorNotAHang() throws {
        // A port nothing listens on: bind a listener, note its port, close it.
        let l = try SocketListener.loopbackTCP(port: 0)
        let port = try XCTUnwrap(l.boundPort)
        l.closeListener()
        XCTAssertThrowsError(try SocketConnection.connectTCP(address: "127.0.0.1", port: port, timeout: 2))
    }

    func testConnectTCPCancelledReturnsPromptly() {
        // 192.0.2.1 is reserved for documentation: the connect gets no answer (or no route), never a connection.
        XCTAssertThrowsError(try SocketConnection.connectTCP(address: "192.0.2.1", port: 7070, timeout: 30, cancelled: { true }))
    }

    // MARK: the configuration

    func testTargetsParse() throws {
        XCTAssertEqual(try DialTarget.parse("10.0.2.100:7070"), DialTarget(address: "10.0.2.100", port: 7070))
        XCTAssertEqual(try DialTarget.parse("  10.0.2.100:7070 \n"), DialTarget(address: "10.0.2.100", port: 7070))
        for bad in ["", "10.0.2.100", ":7070", "10.0.2.100:", "10.0.2.100:0", "10.0.2.100:70000", "host.example:7070",
                    "10.0.2:7070", "10.0.2.100:7070:1"] {
            XCTAssertThrowsError(try DialTarget.parse(bad), bad)
        }
    }

    func testTheFileIsOneAddressLine() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("dldialcfg-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let path = dir.appendingPathComponent("guest-dialout").path
        XCTAssertEqual(DialConfigFile.read(path: path), .missing)
        try "# written by DeviceLab\n\n10.0.2.100:7070\n".write(toFile: path, atomically: true, encoding: .utf8)
        XCTAssertEqual(DialConfigFile.read(path: path), .target(DialTarget(address: "10.0.2.100", port: 7070)))
        try "10.0.2.100:7070\n10.0.2.101:7070\n".write(toFile: path, atomically: true, encoding: .utf8)
        guard case .invalid = DialConfigFile.read(path: path) else { return XCTFail("two lines are invalid") }
        try "# only a comment\n".write(toFile: path, atomically: true, encoding: .utf8)
        guard case .invalid = DialConfigFile.read(path: path) else { return XCTFail("no line is invalid") }
        try "not an address".write(toFile: path, atomically: true, encoding: .utf8)
        guard case .invalid = DialConfigFile.read(path: path) else { return XCTFail("garbage is invalid") }
    }
}

final class Locked<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: T
    init(_ value: T) { stored = value }
    var value: T {
        get { lock.lock(); defer { lock.unlock() }; return stored }
        set { lock.lock(); stored = newValue; lock.unlock() }
    }
}
