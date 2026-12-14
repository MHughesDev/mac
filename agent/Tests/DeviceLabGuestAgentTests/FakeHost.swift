import DeviceLabGuestAgent
import Foundation

/// A minimal stand-in for DeviceLab's host-side guest client: it connects over
/// the test transport, writes request lines and reads response lines.
final class FakeHost {
    let connection: SocketConnection
    private var framer = LineFramer()
    private var nextID = 1

    init(connection: SocketConnection) {
        self.connection = connection
    }

    func sendRaw(_ text: String) {
        _ = connection.sendAll(Data(text.utf8))
    }

    /// Sends a request and returns the response with the same id.
    @discardableResult
    func call(_ method: String, _ params: [String: JSONValue] = [:]) throws -> JSONValue {
        let id = nextID
        nextID += 1
        let request = JSONValue.object(["id": .int(id), "method": .string(method), "params": .object(params)])
        guard connection.sendAll(LineFramer.frame(request)) else { throw FakeHostError.closed }
        return try readMessage()
    }

    func hello(token: String, proto: String = GuestProtocol.identifier) throws -> JSONValue {
        try call("hello", ["protocol": .string(proto), "token": .string(token)])
    }

    /// Reads one response line; throws `closed` at end of stream.
    func readMessage() throws -> JSONValue {
        var buffer = [UInt8](repeating: 0, count: 4096)
        while true {
            if let line = try framer.nextLine() {
                return try JSONValue.parse(line)
            }
            let n = connection.receive(into: &buffer)
            if n <= 0 { throw FakeHostError.closed }
            framer.append(buffer[0..<n])
        }
    }

    /// True when the agent has closed the connection.
    func isClosedByPeer() -> Bool {
        var buffer = [UInt8](repeating: 0, count: 16)
        return connection.receive(into: &buffer) <= 0
    }
}

enum FakeHostError: Error {
    case closed
}
