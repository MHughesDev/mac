import DeviceLabGuestAgent
import Foundation
import XCTest

private let token = "test-token-0123456789"

private func makeSession(token: String? = token, registry: CapabilityRegistry = AgentServer.defaultRegistry()) -> GuestSession {
    GuestSession(
        registry: registry,
        tokens: StaticTokenSource(token),
        info: AgentInfo(osVersion: "15.2")
    )
}

private func line(_ text: String) -> Data { Data(text.utf8) }

private func call(_ session: GuestSession, id: Int, _ method: String, _ params: [String: JSONValue] = [:]) -> SessionReply {
    session.handle(Request(id: id, method: method, params: params))
}

private func hello(_ session: GuestSession, id: Int = 1, token presented: String = token, proto: String = GuestProtocol.identifier) -> SessionReply {
    call(session, id: id, "hello", ["protocol": .string(proto), "token": .string(presented)])
}

private func errorCode(_ reply: SessionReply) -> String? {
    reply.message["error"]?["code"]?.stringValue
}

final class FramingTests: XCTestCase {
    func testSplitsLinesAcrossChunks() throws {
        var framer = LineFramer()
        framer.append(Array(#"{"id":1,"meth"#.utf8))
        XCTAssertNil(try framer.nextLine())
        framer.append(Array("od\":\"health\"}\n{\"id\":2}\n{\"id\"".utf8))
        XCTAssertEqual(try framer.nextLine(), line(#"{"id":1,"method":"health"}"#))
        XCTAssertEqual(try framer.nextLine(), line(#"{"id":2}"#))
        XCTAssertNil(try framer.nextLine())
        XCTAssertEqual(framer.pendingByteCount, 5)
    }

    func testSkipsEmptyLinesAndStripsCarriageReturn() throws {
        var framer = LineFramer()
        framer.append(Array("\n\r\n{\"id\":1}\r\n".utf8))
        XCTAssertEqual(try framer.nextLine(), line(#"{"id":1}"#))
        XCTAssertNil(try framer.nextLine())
    }

    func testRejectsOverlongLine() {
        var framer = LineFramer(maxLineBytes: 8)
        framer.append(Array("0123456789".utf8))
        XCTAssertThrowsError(try framer.nextLine()) { error in
            XCTAssertEqual(error as? LineFramer.FramingError, .lineTooLong)
        }
    }

    func testRejectsOverlongCompleteLine() {
        var framer = LineFramer(maxLineBytes: 4)
        framer.append(Array("0123456789\n".utf8))
        XCTAssertThrowsError(try framer.nextLine())
    }

    func testFrameIsOneLine() throws {
        let framed = LineFramer.frame(.object(["id": .int(3), "result": .string("a\nb")]))
        XCTAssertEqual(framed.last, 0x0A)
        XCTAssertEqual(framed.filter { $0 == 0x0A }.count, 1)
        var framer = LineFramer()
        framer.append(framed)
        let decoded = try JSONValue.parse(try XCTUnwrap(framer.nextLine()))
        XCTAssertEqual(decoded["result"], .string("a\nb"))
    }
}

final class SessionTests: XCTestCase {
    func testHelloSucceedsAndAdvertisesTheDaemonsMethods() {
        let session = makeSession()
        let reply = hello(session, id: 7)
        XCTAssertFalse(reply.closeAfter)
        XCTAssertTrue(session.isAuthenticated)
        XCTAssertEqual(reply.message["id"], .int(7))
        let result = reply.message["result"]
        XCTAssertEqual(result?["protocol"], .string("devicelab-guest/1"))
        XCTAssertEqual(result?["guest"]?["name"], .string("devicelab-guest-agent"))
        XCTAssertEqual(result?["guest"]?["version"], .string(AgentInfo.version))
        XCTAssertEqual(result?["os"]?["family"], .string("macos"))
        XCTAssertEqual(result?["os"]?["version"], .string("15.2"))
        XCTAssertEqual(result?["capabilities"], .array(["health", "pull_file", "push_file", "install_app", "list_apps"].map { JSONValue.string($0) }))
    }

    func testWrongTokenIsUnauthorizedAndCloses() {
        let session = makeSession()
        let reply = hello(session, token: "nope")
        XCTAssertEqual(errorCode(reply), "unauthorized")
        XCTAssertTrue(reply.closeAfter)
        XCTAssertFalse(session.isAuthenticated)
    }

    func testTokenIsNeverEchoed() {
        let session = makeSession()
        let secret = "presented-secret-value"
        let reply = hello(session, token: secret)
        let text = String(decoding: reply.message.serialized(), as: UTF8.self)
        XCTAssertFalse(text.contains(secret))
        XCTAssertFalse(text.contains(token))
    }

    func testUnprovisionedTokenRejectsEveryHello() {
        let session = makeSession(token: nil)
        let reply = hello(session, token: "")
        XCTAssertEqual(errorCode(reply), "unauthorized")
        XCTAssertTrue(reply.closeAfter)
    }

    func testWrongProtocolIsUnsupportedAndKeepsTheConnection() {
        let session = makeSession()
        let reply = hello(session, proto: "devicelab-guest/2")
        XCTAssertEqual(errorCode(reply), "unsupported")
        XCTAssertTrue(reply.message["error"]?["message"]?.stringValue?.contains(GuestProtocol.identifier) ?? false)
        XCTAssertFalse(reply.closeAfter)
        XCTAssertFalse(session.isAuthenticated)
        // The host may retry with a version the guest speaks.
        XCTAssertNotNil(hello(session, id: 2).message["result"])
    }

    func testHelloWithoutTokenIsUnauthorizedAndCloses() {
        let session = makeSession()
        let reply = call(session, id: 1, "hello", ["protocol": .string(GuestProtocol.identifier)])
        XCTAssertEqual(errorCode(reply), "unauthorized")
        XCTAssertTrue(reply.closeAfter)
        XCTAssertFalse(session.isAuthenticated)
    }

    func testCallsBeforeHelloAreUnauthorized() {
        let session = makeSession()
        for method in ["health", "exec", "make_coffee"] {
            let reply = call(session, id: 4, method)
            XCTAssertEqual(errorCode(reply), "unauthorized", method)
            XCTAssertEqual(reply.message["id"], .int(4))
            XCTAssertFalse(reply.closeAfter)
        }
        XCTAssertNotNil(hello(session, id: 5).message["result"])
    }

    func testSecondHelloIsBadParams() {
        let session = makeSession()
        _ = hello(session)
        let reply = hello(session, id: 2)
        XCTAssertEqual(errorCode(reply), "bad_params")
        XCTAssertFalse(reply.closeAfter)
        XCTAssertTrue(session.isAuthenticated)
    }

    func testHealth() {
        let session = makeSession()
        _ = hello(session)
        let reply = call(session, id: 2, "health")
        XCTAssertEqual(reply.message["id"], .int(2))
        XCTAssertEqual(reply.message["result"]?["ok"], .bool(true))
        XCTAssertNotNil(reply.message["result"]?["uptime_s"]?.intValue)
        XCTAssertNil(reply.message["error"])
    }

    func testUnknownMethod() {
        let session = makeSession()
        _ = hello(session)
        let reply = call(session, id: 3, "make_coffee")
        XCTAssertEqual(errorCode(reply), "unknown_method")
        XCTAssertEqual(reply.message["id"], .int(3))
        XCTAssertFalse(reply.closeAfter)
    }

    func testProtocolMethodNotServedIsUnsupported() {
        let session = makeSession()
        _ = hello(session)
        for method in ["exec", "launch_app", "terminate_app", "ui_tree", "open_url", "clipboard_get", "set_display_size", "tap"] {
            let reply = call(session, id: 5, method)
            XCTAssertEqual(errorCode(reply), "unsupported", method)
            XCTAssertFalse(reply.closeAfter)
        }
    }

    func testInvalidJSONIsBadParamsWithNullID() {
        let session = makeSession()
        _ = hello(session)
        let reply = session.handle(line: line("{not json"))
        XCTAssertEqual(errorCode(reply), "bad_params")
        XCTAssertEqual(reply.message["id"], .null)
        XCTAssertFalse(reply.closeAfter)
    }

    func testMalformedRequestsAreBadParams() {
        let session = makeSession()
        _ = hello(session)
        let cases: [(String, JSONValue)] = [
            (#"[1,2]"#, .null),
            (#"{"method":"health"}"#, .null),
            (#"{"id":"1","method":"health"}"#, .null),
            (#"{"id":true,"method":"health"}"#, .null),
            (#"{"id":9,"method":"health","params":[1]}"#, .int(9)),
        ]
        for (text, id) in cases {
            let reply = session.handle(line: line(text))
            XCTAssertEqual(errorCode(reply), "bad_params", text)
            XCTAssertEqual(reply.message["id"], id, text)
        }
    }

    func testParamsMayBeOmittedButNotNull() {
        let session = makeSession()
        _ = hello(session)
        XCTAssertEqual(session.handle(line: line(#"{"id":2,"method":"health"}"#)).message["result"]?["ok"], .bool(true))
        // The protocol: `params` present and not an object is bad_params, and null is not an object.
        let null = session.handle(line: line(#"{"id":3,"method":"health","params":null}"#))
        XCTAssertEqual(errorCode(null), "bad_params")
        XCTAssertEqual(null.message["id"], .int(3))
    }

    func testMissingOrNonStringMethodIsUnknownMethod() {
        let session = makeSession()
        _ = hello(session)
        for text in [#"{"id":5,"params":{}}"#, #"{"id":5,"method":7}"#, #"{"id":5,"method":["health"]}"#, #"{"id":5,"method":"","params":{}}"#] {
            let reply = session.handle(line: line(text))
            XCTAssertEqual(errorCode(reply), "unknown_method", text)
            XCTAssertEqual(reply.message["id"], .int(5), text)
        }
    }

    func testHelloChecksTheTokenBeforeTheProtocol() {
        for params in [#"{"protocol":"devicelab-guest/99","token":"wrong"}"#, #"{"protocol":"devicelab-guest/99"}"#,
                       #"{"protocol":"devicelab-guest/1"}"#, #"{"token":5}"#, #"{}"#] {
            let session = makeSession()
            let reply = session.handle(line: line(#"{"id":1,"method":"hello","params":\#(params)}"#))
            XCTAssertEqual(errorCode(reply), "unauthorized", params)
            XCTAssertTrue(reply.closeAfter, params)
        }
        let session = makeSession()
        let other = hello(session, proto: "devicelab-guest/99")
        XCTAssertEqual(errorCode(other), "unsupported")
        XCTAssertFalse(other.closeAfter)
    }

    func testMalformedLineBeforeHelloIsBadParams() {
        let session = makeSession()
        let reply = session.handle(line: line("garbage"))
        XCTAssertEqual(errorCode(reply), "bad_params")
        XCTAssertFalse(reply.closeAfter)
    }

    func testCapabilityRefreshWaitsForTheFailureReplyToBeSent() {
        final class LostHelper: SessionRelay, @unchecked Sendable {
            private let lock = NSLock()
            private var connected = true
            var availableMethods: Set<String> {
                lock.lock()
                defer { lock.unlock() }
                return connected ? ["exec"] : []
            }
            func call(method: String, params: [String: JSONValue], session: Int, timeout: TimeInterval) throws -> JSONValue {
                lock.lock()
                connected = false
                lock.unlock()
                throw ProtocolError(.failed, "helper disconnected")
            }
        }
        let registry = AgentServer.defaultRegistry(relay: LostHelper())
        let session = makeSession(registry: registry)
        _ = hello(session)
        let finished = DispatchSemaphore(value: 0)
        session.handle(line: line(#"{"id":2,"method":"exec","params":{"argv":["true"]}}"#), afterReply: {
            finished.signal()
        }, respond: { reply in
            XCTAssertEqual(errorCode(reply), "failed")
            // Simulate the hub's refresh check at the exact point of writing.
            XCTAssertFalse(session.shouldCloseToRefreshCapabilities)
        })
        XCTAssertEqual(finished.wait(timeout: .now() + 5), .success)
        XCTAssertTrue(session.shouldCloseToRefreshCapabilities)
    }

    func testHandlerErrorsAreReported() {
        struct Boom: Error {}
        struct Flaky: Capability {
            let name = "flaky"
            var methods: [String: MethodHandler] {
                [
                    "fails_cleanly": { _ in throw ProtocolError(.timeout, "took too long") },
                    "fails_badly": { _ in throw Boom() },
                    "echo": { params in .object(params) },
                ]
            }
        }
        let registry = AgentServer.defaultRegistry()
        registry.register(Flaky())
        let session = makeSession(registry: registry)
        let caps = hello(session).message["result"]?["capabilities"]
        // Each capability name is a method name.
        XCTAssertEqual(caps, .array(["health", "pull_file", "push_file", "install_app", "list_apps", "echo", "fails_badly", "fails_cleanly"].map { JSONValue.string($0) }))
        XCTAssertEqual(errorCode(call(session, id: 2, "fails_cleanly")), "timeout")
        XCTAssertEqual(errorCode(call(session, id: 3, "fails_badly")), "failed")
        XCTAssertEqual(call(session, id: 4, "echo", ["x": .int(1)]).message["result"], .object(["x": .int(1)]))
    }

    func testConstantTimeEquals() {
        XCTAssertTrue(constantTimeEquals("abc", "abc"))
        XCTAssertFalse(constantTimeEquals("abc", "abd"))
        XCTAssertFalse(constantTimeEquals("abc", "abcd"))
        XCTAssertFalse(constantTimeEquals("", "a"))
    }
}
