import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

// The transport layer: a stream listener and its connections. Production is
// vsock inside the macOS VM; tests (and Linux CI) use a Unix or loopback TCP
// socket. The session and framing never know which one carries them.

public protocol Connection: AnyObject {
    /// Reads up to `buffer.count` bytes. Returns the count, 0 at end of
    /// stream, or a negative number on error.
    func receive(into buffer: inout [UInt8]) -> Int
    /// Writes all of `data`. Returns false if the peer has gone.
    func sendAll(_ data: Data) -> Bool
    /// Idempotent.
    func closeConnection()
    /// The peer's user id, when the transport can tell (Unix sockets). The
    /// session-helper relay accepts only the console user this way.
    func peerUID() -> UInt32?
}

extension Connection {
    public func peerUID() -> UInt32? { nil }
}

public protocol Listener: AnyObject {
    /// Blocks until a peer connects.
    func acceptConnection() throws -> Connection
    /// Stops listening. Idempotent.
    func closeListener()
    /// For logs, e.g. `vsock:7070`.
    var endpoint: String { get }
}

public struct TransportError: Error, CustomStringConvertible {
    public let description: String

    public init(message: String) {
        description = message
    }

    /// Describes the current `errno` after a failed system call.
    static func posix(_ call: String) -> TransportError {
        TransportError(message: "\(call): \(String(cString: strerror(errno)))")
    }
}

#if canImport(Darwin)
private let streamType = SOCK_STREAM
#else
private let streamType = Int32(SOCK_STREAM.rawValue)
#endif

/// A peer that hangs up must not kill the agent with SIGPIPE; writes then
/// fail with EPIPE instead.
private let sigpipeIgnored: Void = {
    _ = signal(SIGPIPE, SIG_IGN)
}()

public func ignoreSIGPIPE() {
    _ = sigpipeIgnored
}

/// A connected stream socket.
///
/// Safe to use from several threads: `sendAll` calls are serialized (one
/// whole message at a time), and after `closeConnection()` no call touches the
/// descriptor again, so a reply that finishes late can never be written to a
/// descriptor number the system has since reused.
public final class SocketConnection: Connection {
    public let fd: Int32
    private let lock = NSLock()
    private let sendLock = NSLock()
    private var closed = false

    public init(fd: Int32) {
        ignoreSIGPIPE()
        self.fd = fd
    }

    deinit { closeConnection() }

    private var isClosed: Bool {
        lock.lock()
        defer { lock.unlock() }
        return closed
    }

    public func receive(into buffer: inout [UInt8]) -> Int {
        let fd = self.fd
        while true {
            if isClosed { return -1 }
            let n = buffer.withUnsafeMutableBytes { raw in
                recv(fd, raw.baseAddress, raw.count, 0)
            }
            if n < 0 && errno == EINTR { continue }
            return n
        }
    }

    public func sendAll(_ data: Data) -> Bool {
        sendLock.lock()
        defer { sendLock.unlock() }
        if isClosed { return false }
        let fd = self.fd
        return data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> Bool in
            guard let base = raw.baseAddress else { return true }
            var offset = 0
            while offset < raw.count {
                let n = send(fd, base + offset, raw.count - offset, 0)
                if n < 0 {
                    if errno == EINTR { continue }
                    return false
                }
                offset += n
            }
            return true
        }
    }

    public func closeConnection() {
        lock.lock()
        guard !closed else {
            lock.unlock()
            return
        }
        closed = true
        lock.unlock()
        // Wake a blocked send or receive first, then close the descriptor
        // once no send is using it.
        _ = shutdown(fd, Int32(SHUT_RDWR))
        sendLock.lock()
        _ = close(fd)
        sendLock.unlock()
    }

    /// The peer's uid: `getpeereid` on macOS, `SO_PEERCRED` on Linux. Nil for
    /// sockets that carry no credentials (TCP, vsock).
    public func peerUID() -> UInt32? {
        #if canImport(Darwin)
        var uid: uid_t = 0
        var gid: gid_t = 0
        return getpeereid(fd, &uid, &gid) == 0 ? UInt32(uid) : nil
        #else
        var cred = LinuxUcred()
        var len = socklen_t(MemoryLayout<LinuxUcred>.size)
        guard getsockopt(fd, SOL_SOCKET, linuxSOPeerCred, &cred, &len) == 0 else { return nil }
        return cred.uid
        #endif
    }

    /// Connects to a Unix socket (the fake host in tests uses this).
    public static func connectUnix(path: String) throws -> SocketConnection {
        var addr = try makeUnixAddress(path)
        let fd = socket(AF_UNIX, streamType, 0)
        guard fd >= 0 else { throw TransportError.posix("socket") }
        let rc = withUnsafePointer(to: &addr) { p in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard rc == 0 else {
            let error = TransportError.posix("connect")
            _ = close(fd)
            throw error
        }
        return SocketConnection(fd: fd)
    }

    /// Connects to 127.0.0.1:`port`.
    public static func connectLoopback(port: UInt16) throws -> SocketConnection {
        let fd = socket(AF_INET, streamType, 0)
        guard fd >= 0 else { throw TransportError.posix("socket") }
        var addr = makeLoopbackAddress(port)
        let rc = withUnsafePointer(to: &addr) { p in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard rc == 0 else {
            let error = TransportError.posix("connect")
            _ = close(fd)
            throw error
        }
        return SocketConnection(fd: fd)
    }
}

/// A listening stream socket: vsock (macOS), Unix or loopback TCP.
public final class SocketListener: Listener {
    public let fd: Int32
    public let endpoint: String
    /// The bound TCP port (useful after asking for port 0).
    public private(set) var boundPort: UInt16?
    private let unixPath: String?
    private let lock = NSLock()
    private var closed = false

    private init(fd: Int32, endpoint: String, unixPath: String? = nil) {
        ignoreSIGPIPE()
        self.fd = fd
        self.endpoint = endpoint
        self.unixPath = unixPath
    }

    deinit { closeListener() }

    public func acceptConnection() throws -> Connection {
        while true {
            let client = accept(fd, nil, nil)
            if client >= 0 { return SocketConnection(fd: client) }
            if errno == EINTR { continue }
            throw TransportError.posix("accept")
        }
    }

    public func closeListener() {
        lock.lock()
        defer { lock.unlock() }
        guard !closed else { return }
        closed = true
        _ = shutdown(fd, Int32(SHUT_RDWR))
        _ = close(fd)
        if let unixPath { _ = unlink(unixPath) }
    }

    /// A Unix stream socket at `path` (`mode`, default 0600). A stale socket
    /// file there is replaced.
    public static func unix(path: String, mode: mode_t = 0o600) throws -> SocketListener {
        var addr = try makeUnixAddress(path)
        _ = unlink(path)
        let fd = socket(AF_UNIX, streamType, 0)
        guard fd >= 0 else { throw TransportError.posix("socket") }
        let listener = SocketListener(fd: fd, endpoint: "unix:\(path)", unixPath: path)
        try bindAndListen(fd, &addr)
        _ = chmod(path, mode)
        return listener
    }

    /// A TCP socket on 127.0.0.1 only. For tests; never exposed beyond loopback.
    public static func loopbackTCP(port: UInt16) throws -> SocketListener {
        let fd = socket(AF_INET, streamType, 0)
        guard fd >= 0 else { throw TransportError.posix("socket") }
        var one: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, socklen_t(MemoryLayout<Int32>.size))
        var addr = makeLoopbackAddress(port)
        let listener = SocketListener(fd: fd, endpoint: "tcp:127.0.0.1:\(port)")
        try bindAndListen(fd, &addr)
        var bound = sockaddr_in()
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        let rc = withUnsafeMutablePointer(to: &bound) { p in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(fd, $0, &len) }
        }
        if rc == 0 { listener.boundPort = UInt16(bigEndian: bound.sin_port) }
        return listener
    }

    #if os(macOS)
    /// An AF_VSOCK stream socket on `port`, any CID: the macOS VM's
    /// `VZVirtioSocketDevice` delivers the host's connections here.
    public static func vsock(port: UInt32 = GuestProtocol.defaultVsockPort) throws -> SocketListener {
        let fd = socket(vsockFamily, streamType, 0)
        guard fd >= 0 else { throw TransportError.posix("socket(AF_VSOCK)") }
        var addr = SockaddrVM(
            svm_len: UInt8(MemoryLayout<SockaddrVM>.size),
            svm_family: sa_family_t(vsockFamily),
            svm_reserved1: 0,
            svm_port: port,
            svm_cid: vmaddrCIDAny
        )
        let listener = SocketListener(fd: fd, endpoint: "vsock:\(port)")
        try bindAndListen(fd, &addr)
        return listener
    }
    #endif
}

#if !canImport(Darwin)
// struct ucred from <sys/socket.h> (needs _GNU_SOURCE, so not always imported).
private struct LinuxUcred {
    var pid: Int32 = 0
    var uid: UInt32 = 0
    var gid: UInt32 = 0
}

private let linuxSOPeerCred: Int32 = 17 // SO_PEERCRED
#endif

#if os(macOS)
// <sys/vsock.h> on macOS. Declared here because the header is not part of the
// Darwin module map on every SDK. Port and CID are in host byte order.
//   struct sockaddr_vm { uint8_t svm_len; sa_family_t svm_family;
//                        uint16_t svm_reserved1; uint32_t svm_port; uint32_t svm_cid; };
private let vsockFamily: Int32 = 40 // AF_VSOCK
private let vmaddrCIDAny: UInt32 = 0xFFFF_FFFF // VMADDR_CID_ANY

private struct SockaddrVM {
    var svm_len: UInt8
    var svm_family: sa_family_t
    var svm_reserved1: UInt16
    var svm_port: UInt32
    var svm_cid: UInt32
}
#endif

private func bindAndListen<Address>(_ fd: Int32, _ addr: inout Address, backlog: Int32 = 16) throws {
    let rc = withUnsafePointer(to: &addr) { p in
        p.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            bind(fd, $0, socklen_t(MemoryLayout<Address>.size))
        }
    }
    guard rc == 0 else { throw TransportError.posix("bind") }
    guard listen(fd, backlog) == 0 else { throw TransportError.posix("listen") }
}

private func makeUnixAddress(_ path: String) throws -> sockaddr_un {
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    #if canImport(Darwin)
    addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    #endif
    let bytes = Array(path.utf8)
    let capacity = MemoryLayout.size(ofValue: addr.sun_path)
    guard !bytes.isEmpty, bytes.count < capacity else {
        throw TransportError(message: "unix socket path must be 1..\(capacity - 1) bytes")
    }
    withUnsafeMutableBytes(of: &addr.sun_path) { raw in
        raw.copyBytes(from: bytes)
    }
    return addr
}

private func makeLoopbackAddress(_ port: UInt16) -> sockaddr_in {
    var addr = sockaddr_in()
    addr.sin_family = sa_family_t(AF_INET)
    #if canImport(Darwin)
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    #endif
    addr.sin_port = port.bigEndian
    addr.sin_addr.s_addr = in_addr_t(0x7F00_0001).bigEndian // 127.0.0.1
    return addr
}
