import Foundation

/// Splits a byte stream into JSON lines (`\n`-terminated; a trailing `\r` is
/// tolerated and dropped). Bytes are buffered until a full line arrives.
public struct LineFramer {
    public enum FramingError: Error, Equatable {
        /// A line grew past `maxLineBytes` before its newline arrived.
        case lineTooLong
    }

    public let maxLineBytes: Int
    private var buffer: [UInt8] = []
    /// How much of `buffer` has already been searched for a newline.
    private var scanned = 0

    public init(maxLineBytes: Int = GuestProtocol.maxLineBytes) {
        self.maxLineBytes = maxLineBytes
    }

    public mutating func append<C: Collection>(_ bytes: C) where C.Element == UInt8 {
        buffer.append(contentsOf: bytes)
    }

    /// Returns the next complete line, or nil when more bytes are needed.
    /// Empty lines are skipped.
    public mutating func nextLine() throws -> Data? {
        while true {
            guard let newline = buffer[scanned...].firstIndex(of: 0x0A) else {
                scanned = buffer.count
                if buffer.count > maxLineBytes { throw FramingError.lineTooLong }
                return nil
            }
            var line = Array(buffer[..<newline])
            buffer.removeSubrange(...newline)
            scanned = 0
            if line.last == 0x0D { line.removeLast() }
            if line.count > maxLineBytes { throw FramingError.lineTooLong }
            if line.isEmpty { continue }
            return Data(line)
        }
    }

    /// Bytes held that do not yet form a complete line.
    public var pendingByteCount: Int { buffer.count }

    /// Frames one outgoing message: the serialized JSON plus a newline.
    public static func frame(_ value: JSONValue) -> Data {
        var data = value.serialized()
        data.append(0x0A)
        return data
    }
}
