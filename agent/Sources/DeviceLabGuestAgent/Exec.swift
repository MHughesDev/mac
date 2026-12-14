import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// `exec` (DeviceLab `docs/api/guest-protocol.md`, "exec"): run a program
/// without a shell and return its exit code and output.
///
/// The session helper serves it, so commands run as the logged-in macOS user
/// in their GUI session, never as root. The program gets its own process
/// group; a timeout kills the whole group (SIGKILL), so children it started
/// go with it.
public struct ExecRequest: Equatable, Sendable {
    public static let defaultTimeout: Double = 60
    public static let defaultMaxOutput = 1_048_576

    public var argv: [String]
    public var cwd: String?
    public var env: [String: String]
    public var stdin: [UInt8]
    public var timeout: Double
    public var maxOutput: Int

    public init(argv: [String], cwd: String? = nil, env: [String: String] = [:], stdin: [UInt8] = [],
                timeout: Double = ExecRequest.defaultTimeout, maxOutput: Int = ExecRequest.defaultMaxOutput) {
        self.argv = argv
        self.cwd = cwd
        self.env = env
        self.stdin = stdin
        self.timeout = timeout
        self.maxOutput = maxOutput
    }

    /// Validates `exec`'s params; a bad one is `bad_params`.
    public static func parse(_ params: [String: JSONValue]) throws -> ExecRequest {
        guard case .array(let items)? = params["argv"], !items.isEmpty else {
            throw ProtocolError(.badParams, "exec needs argv, a list of at least one string")
        }
        var argv: [String] = []
        for item in items {
            guard let s = item.stringValue, !s.contains("\0") else {
                throw ProtocolError(.badParams, "argv must hold strings without NUL characters")
            }
            argv.append(s)
        }
        if argv[0].isEmpty { throw ProtocolError(.badParams, "argv[0] is empty") }
        var request = ExecRequest(argv: argv)
        switch params["cwd"] {
        case nil, .some(.null): break
        case .some(.string(let cwd)) where !cwd.isEmpty && !cwd.contains("\0"): request.cwd = cwd
        default: throw ProtocolError(.badParams, "cwd must be a non-empty string")
        }
        switch params["env"] {
        case nil, .some(.null): break
        case .some(.object(let env)):
            for (key, value) in env {
                guard let v = value.stringValue, !key.isEmpty, !key.contains("="), !key.contains("\0"), !v.contains("\0") else {
                    throw ProtocolError(.badParams, "env must map variable names to strings")
                }
                request.env[key] = v
            }
        default: throw ProtocolError(.badParams, "env must be an object of strings")
        }
        switch params["stdin_b64"] {
        case nil, .some(.null): break
        case .some(.string(let b64)):
            guard let data = Data(base64Encoded: b64) else {
                throw ProtocolError(.badParams, "stdin_b64 is not valid base64")
            }
            request.stdin = [UInt8](data)
        default: throw ProtocolError(.badParams, "stdin_b64 must be a base64 string")
        }
        switch params["timeout_s"] {
        case nil, .some(.null): break
        case .some(.int(let t)) where t > 0: request.timeout = Double(t)
        case .some(.double(let t)) where t > 0 && t.isFinite: request.timeout = t
        default: throw ProtocolError(.badParams, "timeout_s must be a positive number")
        }
        switch params["max_output"] {
        case nil, .some(.null): break
        case .some(.int(let m)) where m >= 0: request.maxOutput = m
        default: throw ProtocolError(.badParams, "max_output must be a non-negative integer")
        }
        return request
    }
}

public struct ExecOutcome: Equatable, Sendable {
    public var exitCode: Int
    public var stdout: [UInt8]
    public var stderr: [UInt8]
    /// Either stream was cut at `max_output`.
    public var truncated: Bool

    public init(exitCode: Int, stdout: [UInt8], stderr: [UInt8], truncated: Bool) {
        self.exitCode = exitCode
        self.stdout = stdout
        self.stderr = stderr
        self.truncated = truncated
    }
}

public enum ExecRunner {
    /// After the program exits, how long to keep reading output that a child
    /// it left running still holds open, before returning what arrived.
    public static let drainGrace: Double = 1.0

    /// Runs the program. Throws `failed` when it cannot start and `timeout`
    /// when it runs past `timeout` (the process group is killed and the
    /// partial output dropped, as the protocol says).
    public static func run(_ request: ExecRequest, defaultCwd: String) throws -> ExecOutcome {
        let cwd = request.cwd ?? defaultCwd
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: cwd, isDirectory: &isDir), isDir.boolValue else {
            throw ProtocolError(.failed, "cwd \(cwd) is not a directory")
        }

        var environment = ProcessInfo.processInfo.environment
        for (key, value) in request.env { environment[key] = value }
        let envp = environment.map { "\($0.key)=\($0.value)" }

        let stdinPipe = try makePipe()
        let stdoutPipe = try makePipe()
        let stderrPipe = try makePipe()
        var parentEnds: [Int32] = [stdinPipe.write, stdoutPipe.read, stderrPipe.read]
        let childEnds: [Int32] = [stdinPipe.read, stdoutPipe.write, stderrPipe.write]
        defer { for fd in parentEnds where fd >= 0 { _ = close(fd) } }

        let pid: pid_t
        do {
            defer { for fd in childEnds { _ = close(fd) } }
            pid = try spawn(argv: request.argv, envp: envp, cwd: cwd, stdin: stdinPipe.read,
                            stdout: stdoutPipe.write, stderr: stderrPipe.write)
        }

        var out = Collector(limit: request.maxOutput)
        var err = Collector(limit: request.maxOutput)
        var stdinOffset = 0
        if request.stdin.isEmpty {
            _ = close(parentEnds[0])
            parentEnds[0] = -1
        } else {
            _ = fcntl(parentEnds[0], F_SETFL, fcntl(parentEnds[0], F_GETFL) | O_NONBLOCK)
        }

        let deadline = Date().addingTimeInterval(request.timeout)
        var status: Int32?
        var exitedAt: Date?
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)

        while true {
            if status == nil {
                var st: Int32 = 0
                let r = waitpid(pid, &st, WNOHANG)
                if r == pid {
                    status = st
                    exitedAt = Date()
                }
            }
            let readersOpen = parentEnds[1] >= 0 || parentEnds[2] >= 0
            if status != nil {
                if !readersOpen { break }
                if let exitedAt, Date().timeIntervalSince(exitedAt) > drainGrace { break }
            } else if Date() >= deadline {
                _ = kill(-pid, SIGKILL)
                _ = kill(pid, SIGKILL)
                var st: Int32 = 0
                while waitpid(pid, &st, 0) < 0 && errno == EINTR {}
                throw ProtocolError(.timeout, "\(request.argv[0]) ran past \(formatSeconds(request.timeout)) s and was killed")
            }

            var fds: [pollfd] = []
            var which: [Int] = []
            for index in 0..<3 where parentEnds[index] >= 0 {
                fds.append(pollfd(fd: parentEnds[index], events: Int16(index == 0 ? POLLOUT : POLLIN), revents: 0))
                which.append(index)
            }
            let remaining = status == nil ? deadline.timeIntervalSinceNow : drainGrace
            let waitMs = Int32(max(0, min(50, remaining * 1000)))
            if fds.isEmpty {
                usleep(useconds_t(max(1, waitMs) * 1000))
                continue
            }
            let ready = poll(&fds, nfds_t(fds.count), waitMs)
            if ready <= 0 { continue }
            for (slot, index) in which.enumerated() {
                let revents = fds[slot].revents
                if revents == 0 { continue }
                let fd = parentEnds[index]
                if index == 0 {
                    if revents & Int16(POLLOUT) != 0 {
                        let n = request.stdin.withUnsafeBytes { raw in
                            write(fd, raw.baseAddress! + stdinOffset, min(64 * 1024, raw.count - stdinOffset))
                        }
                        if n > 0 { stdinOffset += n }
                        if stdinOffset >= request.stdin.count || (n < 0 && errno != EAGAIN && errno != EINTR) {
                            _ = close(fd)
                            parentEnds[0] = -1
                        }
                    } else {
                        // POLLERR / POLLHUP: the program closed its stdin.
                        _ = close(fd)
                        parentEnds[0] = -1
                    }
                    continue
                }
                let n = buffer.withUnsafeMutableBytes { raw in read(fd, raw.baseAddress, raw.count) }
                if n > 0 {
                    if index == 1 { out.append(buffer[0..<n]) } else { err.append(buffer[0..<n]) }
                } else if n == 0 || (errno != EAGAIN && errno != EINTR) {
                    _ = close(fd)
                    parentEnds[index] = -1
                }
            }
        }

        return ExecOutcome(exitCode: exitCode(status ?? 0), stdout: out.bytes, stderr: err.bytes,
                           truncated: out.truncated || err.truncated)
    }

    /// The `exec` result object. Each stream is a string when it is valid
    /// UTF-8, else base64 under `stdout_b64` / `stderr_b64`. The whole
    /// response must fit in one 4 MiB message, so if it would not, both
    /// streams are cut further (and `truncated` set) until it does.
    public static func result(_ outcome: ExecOutcome, maxMessageBytes: Int = GuestProtocol.maxLineBytes) -> JSONValue {
        var keep = max(outcome.stdout.count, outcome.stderr.count)
        var truncated = outcome.truncated
        while true {
            let value = build(outcome, keep: keep, truncated: truncated)
            // Room for the response envelope ({"id":…,"result":…} and the newline).
            if value.serialized().count + 64 <= maxMessageBytes || keep == 0 { return value }
            keep /= 2
            truncated = true
        }
    }

    private static func build(_ o: ExecOutcome, keep: Int, truncated: Bool) -> JSONValue {
        var result: [String: JSONValue] = ["exit_code": .int(o.exitCode)]
        for (name, bytes) in [("stdout", o.stdout), ("stderr", o.stderr)] {
            let cut = bytes.count > keep
            let kept = Array(bytes.prefix(keep))
            if let text = utf8Text(kept, mayEndMidCharacter: cut || truncated) {
                result[name] = .string(text)
            } else {
                result["\(name)_b64"] = .string(Data(kept).base64EncodedString())
            }
        }
        if truncated || o.stdout.count > keep || o.stderr.count > keep { result["truncated"] = .bool(true) }
        return .object(result)
    }

    /// The bytes as text when they are valid UTF-8. When the stream was cut,
    /// a character split by the cut (up to 3 trailing bytes) is dropped so
    /// that text stays text.
    static func utf8Text(_ bytes: [UInt8], mayEndMidCharacter: Bool) -> String? {
        let attempts = mayEndMidCharacter ? min(3, bytes.count) : 0
        for drop in 0...attempts {
            let slice = bytes.dropLast(drop)
            let text = String(decoding: slice, as: UTF8.self)
            if text.utf8.elementsEqual(slice) { return text }
        }
        return nil
    }

    /// 128 + n for a program ended by signal n, as the protocol asks.
    static func exitCode(_ status: Int32) -> Int {
        let signal = status & 0x7F
        if signal == 0 { return Int((status >> 8) & 0xFF) }
        return 128 + Int(signal)
    }

    private static func formatSeconds(_ s: Double) -> String {
        s == s.rounded() ? String(Int(s)) : String(s)
    }

    private struct Collector {
        let limit: Int
        var bytes: [UInt8] = []
        var truncated = false

        init(limit: Int) { self.limit = limit }

        mutating func append(_ chunk: ArraySlice<UInt8>) {
            let room = limit - bytes.count
            if chunk.count > room {
                truncated = true
                if room > 0 { bytes.append(contentsOf: chunk.prefix(room)) }
            } else {
                bytes.append(contentsOf: chunk)
            }
        }
    }

    private static func makePipe() throws -> (read: Int32, write: Int32) {
        var fds: [Int32] = [-1, -1]
        guard pipe(&fds) == 0 else { throw ProtocolError(.failed, "pipe: \(String(cString: strerror(errno)))") }
        for fd in fds { _ = fcntl(fd, F_SETFD, FD_CLOEXEC) }
        return (fds[0], fds[1])
    }

    /// `posix_spawnp` (argv[0] looked up on the helper's own PATH) in a new
    /// process group, with default signal handling (the agent ignores
    /// SIGPIPE; the program must not inherit that) and no inherited
    /// descriptors besides 0, 1 and 2.
    private static func spawn(argv: [String], envp: [String], cwd: String,
                              stdin: Int32, stdout: Int32, stderr: Int32) throws -> pid_t {
        #if canImport(Darwin)
        var actions: posix_spawn_file_actions_t?
        var attr: posix_spawnattr_t?
        #else
        var actions = posix_spawn_file_actions_t()
        var attr = posix_spawnattr_t()
        #endif
        posix_spawn_file_actions_init(&actions)
        defer { posix_spawn_file_actions_destroy(&actions) }
        posix_spawnattr_init(&attr)
        defer { posix_spawnattr_destroy(&attr) }

        posix_spawn_file_actions_adddup2(&actions, stdin, 0)
        posix_spawn_file_actions_adddup2(&actions, stdout, 1)
        posix_spawn_file_actions_adddup2(&actions, stderr, 2)
        posix_spawn_file_actions_addchdir_np(&actions, cwd)

        var flags = Int32(POSIX_SPAWN_SETPGROUP) | Int32(POSIX_SPAWN_SETSIGDEF) | Int32(POSIX_SPAWN_SETSIGMASK)
        #if canImport(Darwin)
        flags |= Int32(POSIX_SPAWN_CLOEXEC_DEFAULT)
        #endif
        posix_spawnattr_setflags(&attr, Int16(truncatingIfNeeded: flags))
        posix_spawnattr_setpgroup(&attr, 0)
        var defaults = sigset_t()
        sigemptyset(&defaults)
        for sig in [SIGPIPE, SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGCHLD] { sigaddset(&defaults, sig) }
        posix_spawnattr_setsigdefault(&attr, &defaults)
        var mask = sigset_t()
        sigemptyset(&mask)
        posix_spawnattr_setsigmask(&attr, &mask)

        var cArgv = argv.map { strdup($0) }
        cArgv.append(nil)
        var cEnv = envp.map { strdup($0) }
        cEnv.append(nil)
        defer {
            for p in cArgv { free(p) }
            for p in cEnv { free(p) }
        }
        var pid: pid_t = 0
        let rc = posix_spawnp(&pid, argv[0], &actions, &attr, cArgv, cEnv)
        guard rc == 0 else {
            throw ProtocolError(.failed, "\(argv[0]): \(String(cString: strerror(rc)))")
        }
        return pid
    }
}

extension ExecRunner {
    /// The helper's user's home, `exec`'s default `cwd`: `$HOME`, else the
    /// password database.
    public static func userHome() -> String {
        if let home = ProcessInfo.processInfo.environment["HOME"], !home.isEmpty { return home }
        if let pw = getpwuid(getuid()), let dir = pw.pointee.pw_dir { return String(cString: dir) }
        return "/"
    }
}
