// The bridge to the guest agent. The core reaches the macOS guest agent (vsock port 7070) through a loopback TCP
// port that this helper listens on: each connection to it becomes one vsock connection to the guest, and the two
// are joined as a raw byte relay until either side closes. The pump is the DeviceLab apple_vz GuestBridge; what is
// new is that the helper opens the listener itself (its port is `guest_port` in the `ready` event) because the
// core's control channel is stdin and stdout, not a socket.

import Foundation
import Virtualization

/// Copies bytes both ways between a wire connection (the service) and a vsock connection to the guest agent until
/// either side closes, then closes both. The VZVirtioSocketConnection is only touched on the main thread (it is
/// closed there); its file descriptor, read on main when the connection arrived, is used from the two pump threads.
final class GuestBridge {
    private let connection: VZVirtioSocketConnection
    private let guestFD: Int32
    private let lock = NSLock()
    private var running = 0  // pump threads still copying; guarded by lock

    init(connection: VZVirtioSocketConnection, guestFD: Int32) {
        self.connection = connection
        self.guestFD = guestFD
    }

    /// Runs on the wire connection's thread after the `guest` reply was sent; owns clientFD from here on.
    func start(clientFD: Int32, buffered: Data) {
        if !buffered.isEmpty && !writeAll(guestFD, buffered) {
            Darwin.close(clientFD)
            cancel()
            return
        }
        lock.lock()
        running = 2
        lock.unlock()
        for (from, to, name) in [(clientFD, guestFD, "service-to-guest"), (guestFD, clientFD, "guest-to-service")] {
            let thread = Thread { [self] in
                self.pump(from: from, to: to, clientFD: clientFD)
            }
            thread.name = "devicelab-guest-\(name)"
            thread.start()
        }
    }

    private func pump(from: Int32, to: Int32, clientFD: Int32) {
        var chunk = [UInt8](repeating: 0, count: 65536)
        let capacity = chunk.count
        while true {
            let n = chunk.withUnsafeMutableBytes { raw -> Int in
                Darwin.read(from, raw.baseAddress, capacity)
            }
            if n < 0 && errno == EINTR {
                continue
            }
            if n <= 0 || !writeAll(to, Data(chunk[0..<n])) {
                break
            }
        }
        // Wake the other direction's read; the last thread out closes both ends.
        Darwin.shutdown(from, SHUT_RDWR)
        Darwin.shutdown(to, SHUT_RDWR)
        lock.lock()
        running -= 1
        let last = running == 0
        lock.unlock()
        if last {
            Darwin.close(clientFD)
            cancel()
        }
    }

    /// Closes the vsock connection (on main, where VZ objects live). Also used when the handoff never ran.
    func cancel() {
        let c = connection
        DispatchQueue.main.async {
            c.close()
        }
    }
}

/// A vsock connect in flight. Only touched on main: the connect's completion and a timed-out waiter agree there on
/// who closes a connection that arrives too late.
final class PendingGuestConnect {
    var abandoned = false
}

/// The loopback listener (127.0.0.1, an ephemeral port).
final class GuestRelay {
    private(set) var port: UInt16 = 0
    private var listenFD: Int32 = -1
    private let connect: () throws -> GuestBridge

    init(connect: @escaping () throws -> GuestBridge) {
        self.connect = connect
    }

    func start() throws {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw HelperFailure("cannot open the guest relay socket: errno \(errno)")
        }
        var yes: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: UInt32(0x7F00_0001).bigEndian)
        let bound = withUnsafePointer(to: &addr) { p -> Int32 in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) { sp in
                Darwin.bind(fd, sp, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, listen(fd, 8) == 0 else {
            Darwin.close(fd)
            throw HelperFailure("cannot listen for the guest relay: errno \(errno)")
        }
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        _ = withUnsafeMutablePointer(to: &addr) { p in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) { sp in
                getsockname(fd, sp, &len)
            }
        }
        port = UInt16(bigEndian: addr.sin_port)
        listenFD = fd
        let thread = Thread { [self] in
            self.acceptLoop()
        }
        thread.name = "vz-guest-relay"
        thread.start()
    }

    private func acceptLoop() {
        while true {
            let client = accept(listenFD, nil, nil)
            if client < 0 {
                if errno == EINTR {
                    continue
                }
                return
            }
            let thread = Thread { [self] in
                do {
                    let bridge = try self.connect()
                    bridge.start(clientFD: client, buffered: Data())
                } catch {
                    logLine("vz-helper: guest connection refused: \(error)")
                    Darwin.close(client)
                }
            }
            thread.name = "vz-guest-connect"
            thread.start()
        }
    }
}
