// devicelab-guest-agent: the DeviceLab macOS guest agent (DeviceLab ADR-0029).
//
// Runs as a launchd daemon (root) inside a DeviceLab macOS VM and serves the
// guest protocol (devicelab-guest/1) to the host over vsock. Methods that need
// the logged-in user's GUI session are relayed to the session helper
// (devicelab-guest-session), which connects over a local Unix socket.

import DeviceLabGuestAgent
import Foundation

let usage = """
    usage: devicelab-guest-agent [--listen ENDPOINT] [--token-file PATH]
                                 [--session-socket PATH|none] [--session-allow-uid UID]
           devicelab-guest-agent --version

      --listen      vsock:PORT (default vsock:\(GuestProtocol.defaultVsockPort), macOS only),
                    unix:PATH or tcp:PORT (127.0.0.1 only; for tests)
      --token-file  the per-device token DeviceLab provisions
                    (default \(GuestProtocol.defaultTokenPath), mode 0600)
      --session-socket  where the session helper connects
                    (default \(SessionHelperProtocol.defaultSocketPath)); none disables
                    the relay (exec is then unsupported)
      --session-allow-uid  accept a helper running as UID instead of the console
                    user (development and tests only)

    """

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("devicelab-guest-agent: \(message)\n".utf8))
    exit(2)
}

let logSink: LogSink = { message in
    let stamp = ISO8601DateFormatter().string(from: Date())
    FileHandle.standardError.write(Data("\(stamp) \(message)\n".utf8))
}

var listenSpec = "vsock:\(GuestProtocol.defaultVsockPort)"
var tokenPath = GuestProtocol.defaultTokenPath
var sessionSocket = SessionHelperProtocol.defaultSocketPath
var allowUID: UInt32?

var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let arg = args.removeFirst()
    switch arg {
    case "--version":
        print("\(AgentInfo.name) \(AgentInfo.version) (\(GuestProtocol.identifier))")
        exit(0)
    case "-h", "--help":
        print(usage, terminator: "")
        exit(0)
    case "--listen":
        guard !args.isEmpty else { fail("--listen needs a value") }
        listenSpec = args.removeFirst()
    case "--token-file":
        guard !args.isEmpty else { fail("--token-file needs a value") }
        tokenPath = args.removeFirst()
    case "--session-socket":
        guard !args.isEmpty else { fail("--session-socket needs a value") }
        sessionSocket = args.removeFirst()
    case "--session-allow-uid":
        guard !args.isEmpty, let uid = UInt32(args.removeFirst()) else { fail("--session-allow-uid needs a uid") }
        allowUID = uid
    default:
        fail("unknown argument \(arg)\n\(usage)")
    }
}

func makeListener(_ spec: String) throws -> Listener {
    guard let colon = spec.firstIndex(of: ":") else { fail("bad --listen \(spec)") }
    let scheme = String(spec[..<colon])
    let value = String(spec[spec.index(after: colon)...])
    switch scheme {
    case "vsock":
        #if os(macOS)
        guard let port = UInt32(value) else { fail("bad vsock port \(value)") }
        return try SocketListener.vsock(port: port)
        #else
        fail("vsock is only available on macOS; use unix:PATH or tcp:PORT")
        #endif
    case "unix":
        return try SocketListener.unix(path: value)
    case "tcp":
        guard let port = UInt16(value) else { fail("bad tcp port \(value)") }
        return try SocketListener.loopbackTCP(port: port)
    default:
        fail("bad --listen scheme \(scheme)")
    }
}

/// The session-helper socket: its directory is created owned by the daemon's
/// user (root in production), mode 0755; the socket itself is 0666 because
/// the hub checks each peer's uid rather than relying on the file mode.
func makeHub(_ path: String) -> SessionHelperHub? {
    if path == "none" { return nil }
    let dir = (path as NSString).deletingLastPathComponent
    do {
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        _ = chmod(dir, 0o755)
        let listener = try SocketListener.unix(path: path, mode: 0o666)
        let policy: PeerPolicy
        if let allowUID {
            policy = { uid in uid == allowUID }
        } else {
            policy = ConsoleUser.policy
        }
        return SessionHelperHub(listener: listener, policy: policy, log: logSink)
    } catch {
        logSink("cannot listen for the session helper on \(path): \(error); exec is unavailable")
        return nil
    }
}

do {
    let listener = try makeListener(listenSpec)
    let hub = makeHub(sessionSocket)
    let server = AgentServer(
        listener: listener,
        registry: AgentServer.defaultRegistry(relay: hub),
        tokens: FileTokenSource(path: tokenPath),
        log: logSink
    )
    hub?.onChange = { [server] in server.capabilitiesChanged() }
    logSink("\(AgentInfo.name) \(AgentInfo.version) starting; token file \(tokenPath)")
    hub?.start()
    server.serve()
} catch {
    fail("cannot listen on \(listenSpec): \(error)")
}
