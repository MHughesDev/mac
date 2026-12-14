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

/// Owns one descriptor shared between threads, so that a close can never
/// race a system call on it. A thread blocked in `recv` or `accept` while
/// another closes the descriptor is woken by `shutdown`; but a thread that has
/// checked "not closed" and is just about to call `recv` or `accept` would
/// otherwise make that call on a descriptor number the system has already
/// handed to a new socket (in the same process: the next connection, or the
/// next listener), and read or accept what belongs to it. Each use holds the
/// gate open (`use`), and the descriptor is closed only once the last use has
/// ended: by `close()` when nothing uses it, else by that last use.
final class DescriptorGate: @unchecked Sendable {
    let fd: Int32
    private let lock = NSLock()
    private var closed = false
    private var users = 0

    init(_ fd: Int32) {
        self.fd = fd
    }

    /// Runs `body` with the descriptor, or returns nil once `close()` has
    /// been called (the descriptor is never touched after that).
    func use<T>(_ body: (Int32) throws -> T) rethrows -> T? {
        lock.lock()
        if closed {
            lock.unlock()
            return nil
        }
        users += 1
        lock.unlock()
        defer {
            lock.lock()
            users -= 1
            let release = closed && users == 0
            lock.unlock()
            if release { _ = systemClose(fd) }
        }
        return try body(fd)
    }

    /// Wakes blocked users (`shutdown`) and closes the descriptor once none
    /// is left. Returns false if it was already closed. Idempotent.
    @discardableResult
    func close() -> Bool {
        lock.lock()
        if closed {
            lock.unlock()
            return false
        }
        closed = true
        let releaseNow = users == 0
        lock.unlock()
        _ = shutdown(fd, Int32(SHUT_RDWR))
        if releaseNow { _ = systemClose(fd) }
        return true
    }
}

/// `close(2)`, by a name that does not clash with the gate's own `close()`.
private func systemClose(_ fd: Int32) -> Int32 {
    #if canImport(Darwin)
    return Darwin.close(fd)
    #else
    return Glibc.close(fd)
    #endif
}

/// A connected stream socket.
///
/// Safe to use from several threads: `sendAll` calls are serialized (one
/// whole message at a time), and no call touches the descriptor after
/// `closeConnection()`, nor does the descriptor number go back to the system
/// while a call is still using it (`DescriptorGate`), so a late reply or a
/// late read can never land on a socket that has since reused the number.
public final class SocketConnection: Connection {
    public let fd: Int32
    private let gate: DescriptorGate
    private let sendLock = NSLock()

    public init(fd: Int32) {
        ignoreSIGPIPE()
        self.fd = fd
        gate = DescriptorGate(fd)
    }

    deinit { closeConnection() }

    public func receive(into buffer: inout [UInt8]) -> Int {
        while true {
            // errno is read inside: the gate's bookkeeping may change it.
            let received = gate.use { fd -> (n: Int, interrupted: Bool) in
                let n = buffer.withUnsafeMutableBytes { raw in recv(fd, raw.baseAddress, raw.count, 0) }
                return (n, n < 0 && errno == EINTR)
            }
            guard let received else { return -1 } // closed
            if received.interrupted { continue }
            return received.n
        }
    }

    public func sendAll(_ data: Data) -> Bool {
        sendLock.lock()
        defer { sendLock.unlock() }
        let sent = gate.use { fd in
            data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> Bool in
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
        return sent ?? false
    }

    public func closeConnection() {
        // Wakes a blocked send or receive; the descriptor is closed once no
        // call is using it.
        gate.close()
    }

    /// The peer's uid: `getpeereid` on macOS, `SO_PEERCRED` on Linux. Nil for
    /// sockets that carry no credentials (TCP, vsock).
    public func peerUID() -> UInt32? {
        gate.use { fd -> UInt32? in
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
        } ?? nil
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

    /// Connects to an IPv4 literal and port, giving up after `timeout` seconds (or as soon as `cancelled()` says
    /// so, checked every quarter second). Keepalive is on, so a host that vanished without closing is noticed.
    public static func connectTCP(address: String, port: UInt16, timeout: TimeInterval,
                                  cancelled: () -> Bool = { false }) throws -> SocketConnection {
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        #if canImport(Darwin)
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        #endif
        addr.sin_port = port.bigEndian
        guard inet_pton(AF_INET, address, &addr.sin_addr) == 1 else {
            throw TransportError(message: "\(address) is not an IPv4 address")
        }
        let fd = socket(AF_INET, streamType, 0)
        guard fd >= 0 else { throw TransportError.posix("socket") }
        func fail(_ error: TransportError) -> TransportError {
            _ = systemClose(fd)
            return error
        }
        let flags = fcntl(fd, F_GETFL)
        guard flags >= 0, fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 else { throw fail(.posix("fcntl")) }
        var on: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_KEEPALIVE, &on, socklen_t(MemoryLayout<Int32>.size))
        let rc = withUnsafePointer(to: &addr) { p in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        if rc != 0 {
            guard errno == EINPROGRESS else { throw fail(.posix("connect")) }
            var waited = 0.0
            while true {
                if cancelled() { throw fail(TransportError(message: "connect: cancelled")) }
                if waited >= timeout { throw fail(TransportError(message: "connect: timed out")) }
                var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                let slice = min(0.25, timeout - waited)
                let ready = poll(&pfd, 1, Int32(slice * 1000))
                if ready < 0 && errno != EINTR { throw fail(.posix("poll")) }
                if ready > 0 { break }
                waited += slice
            }
            var soError: Int32 = 0
            var len = socklen_t(MemoryLayout<Int32>.size)
            guard getsockopt(fd, SOL_SOCKET, SO_ERROR, &soError, &len) == 0 else { throw fail(.posix("getsockopt")) }
            if soError != 0 {
                errno = soError
                throw fail(.posix("connect"))
            }
        }
        guard fcntl(fd, F_SETFL, flags) == 0 else { throw fail(.posix("fcntl")) }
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
    private let gate: DescriptorGate
    /// Wakes a blocked `acceptConnection` on close: `shutdown` does that on
    /// Linux but not for a listening socket on macOS, and the descriptor
    /// itself is closed only once that accept has returned.
    private let wake: (read: Int32, write: Int32)

    private init(fd: Int32, endpoint: String, unixPath: String? = nil) {
        ignoreSIGPIPE()
        self.fd = fd
        gate = DescriptorGate(fd)
        self.endpoint = endpoint
        self.unixPath = unixPath
        var ends: [Int32] = [-1, -1]
        if pipe(&ends) == 0 {
            for end in ends { _ = fcntl(end, F_SETFD, FD_CLOEXEC) }
        } else {
            ends = [-1, -1]
        }
        wake = (ends[0], ends[1])
    }

    deinit {
        closeListener()
        if wake.read >= 0 { _ = systemClose(wake.read) }
        if wake.write >= 0 { _ = systemClose(wake.write) }
    }

    /// Throws once `closeListener()` has been called, without touching the
    /// descriptor: its number may already belong to another socket.
    public func acceptConnection() throws -> Connection {
        while true {
            let wakeFD = wake.read
            let accepted = gate.use { fd -> (client: Int32, error: Int32)? in
                if wakeFD >= 0 {
                    var fds = [pollfd(fd: fd, events: Int16(POLLIN), revents: 0),
                               pollfd(fd: wakeFD, events: Int16(POLLIN), revents: 0)]
                    let ready = poll(&fds, nfds_t(fds.count), -1)
                    if ready < 0 { return (-1, errno) }
                    if fds[1].revents != 0 { return nil } // closed
                }
                let client = accept(fd, nil, nil)
                return (client, client >= 0 ? 0 : errno)
            }
            guard let accepted = accepted ?? nil else { throw TransportError(message: "accept: the listener is closed") }
            if accepted.client >= 0 { return SocketConnection(fd: accepted.client) }
            if accepted.error == EINTR { continue }
            errno = accepted.error
            throw TransportError.posix("accept")
        }
    }

    public func closeListener() {
        // Wakes a blocked accept; the descriptor is closed once no accept is
        // using it.
        guard gate.close() else { return }
        if wake.write >= 0 {
            var byte: UInt8 = 1
            _ = write(wake.write, &byte, 1)
        }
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
