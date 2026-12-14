import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

private let token = "e2e-token-abcdef"

/// End to end: the real server, sessions and socket transport, driven by a
/// fake host over a Unix socket (or loopback TCP), as DeviceLab's client
/// would drive it over vsock.
final class TransportTests: XCTestCase {
    private var server: AgentServer?
    private var socketPath = ""

    override func setUpWithError() throws {
        // Short path: sun_path holds 104 bytes on macOS.
        socketPath = "/tmp/dlga-\(UUID().uuidString.prefix(8)).sock"
        let listener = try SocketListener.unix(path: socketPath)
        let server = AgentServer(listener: listener, registry: AgentServer.defaultRegistry(), tokens: StaticTokenSource(token))
        server.start()
        self.server = server
    }

    override func tearDown() {
        server?.stop()
        server = nil
    }

    private func connect() throws -> FakeHost {
        FakeHost(connection: try SocketConnection.connectUnix(path: socketPath))
    }

    func testHelloThenHealth() throws {
        let host = try connect()
        let hello = try host.hello(token: token)
        XCTAssertEqual(hello["result"]?["protocol"], .string(GuestProtocol.identifier))
        XCTAssertEqual(hello["result"]?["capabilities"], .array(["health", "pull_file", "push_file", "install_app", "list_apps"].map { JSONValue.string($0) }))
        let health = try host.call("health")
        XCTAssertEqual(health["id"], .int(2))
        XCTAssertEqual(health["result"]?["ok"], .bool(true))
        XCTAssertEqual(try host.call("nonexistent")["error"]?["code"], .string("unknown_method"))
        XCTAssertEqual(try host.call("exec", ["argv": .array([.string("true")])])["error"]?["code"], .string("unsupported"))
        // Still serving after errors.
        XCTAssertEqual(try host.call("health")["result"]?["ok"], .bool(true))
    }

    func testWrongTokenClosesTheConnection() throws {
        let host = try connect()
        let reply = try host.hello(token: "wrong")
        XCTAssertEqual(reply["error"]?["code"], .string("unauthorized"))
        XCTAssertTrue(host.isClosedByPeer())
    }

    func testCallBeforeHelloIsUnauthorized() throws {
        let host = try connect()
        XCTAssertEqual(try host.call("health")["error"]?["code"], .string("unauthorized"))
        XCTAssertNotNil(try host.hello(token: token)["result"])
        XCTAssertEqual(try host.call("health")["result"]?["ok"], .bool(true))
    }

    func testAuthenticationIsPerConnection() throws {
        let first = try connect()
        _ = try first.hello(token: token)
        let second = try connect()
        XCTAssertEqual(try second.call("health")["error"]?["code"], .string("unauthorized"))
        XCTAssertEqual(try first.call("health")["result"]?["ok"], .bool(true))
    }

    func testPipelinedRequestsInOneWrite() throws {
        let host = try connect()
        let batch = """
            {"id":1,"method":"hello","params":{"protocol":"\(GuestProtocol.identifier)","token":"\(token)"}}
            {"id":2,"method":"health","params":{}}
            {"id":3,"method":"bogus"}

            """
        host.sendRaw(batch)
        XCTAssertEqual(try host.readMessage()["id"], .int(1))
        XCTAssertEqual(try host.readMessage()["result"]?["ok"], .bool(true))
        XCTAssertEqual(try host.readMessage()["error"]?["code"], .string("unknown_method"))
    }

    func testLoopbackTCPTransport() throws {
        let listener = try SocketListener.loopbackTCP(port: 0)
        let port = try XCTUnwrap(listener.boundPort)
        let server = AgentServer(listener: listener, registry: AgentServer.defaultRegistry(), tokens: StaticTokenSource(token))
        server.start()
        defer { server.stop() }
        let host = FakeHost(connection: try SocketConnection.connectLoopback(port: port))
        XCTAssertNotNil(try host.hello(token: token)["result"])
        XCTAssertEqual(try host.call("health")["result"]?["ok"], .bool(true))
    }
}

final class FileTokenSourceTests: XCTestCase {
    private var path = ""

    override func setUp() {
        path = NSTemporaryDirectory() + "guest-token-\(UUID().uuidString)"
    }

    override func tearDown() {
        _ = unlink(path)
    }

    private func write(_ text: String, mode: mode_t) {
        XCTAssertTrue(FileManager.default.createFile(atPath: path, contents: Data(text.utf8)))
        XCTAssertEqual(chmod(path, mode), 0)
    }

    func testReadsTokenAndTrimsNewline() {
        write("abc123\n", mode: 0o600)
        XCTAssertEqual(try FileTokenSource(path: path).expectedToken().get(), "abc123")
    }

    func testMissingFileFailsClosed() {
        XCTAssertThrowsError(try FileTokenSource(path: path).expectedToken().get())
    }

    func testEmptyFileFailsClosed() {
        write("\n", mode: 0o600)
        XCTAssertThrowsError(try FileTokenSource(path: path).expectedToken().get())
    }

    func testGroupOrWorldReadableFileFailsClosed() {
        write("abc123", mode: 0o644)
        XCTAssertThrowsError(try FileTokenSource(path: path).expectedToken().get())
    }

    func testHelloUsesTheFile() {
        write("file-token", mode: 0o600)
        let session = GuestSession(registry: AgentServer.defaultRegistry(), tokens: FileTokenSource(path: path))
        let reply = session.handle(Request(id: 1, method: "hello", params: [
            "protocol": .string(GuestProtocol.identifier), "token": .string("file-token"),
        ]))
        XCTAssertNotNil(reply.message["result"])
    }
}
