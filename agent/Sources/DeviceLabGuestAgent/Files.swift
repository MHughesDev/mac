import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// `push_file` and `pull_file` (DeviceLab `docs/api/guest-protocol.md`).
///
/// The root daemon serves them (the protocol's "macOS guest internals"), so
/// any absolute path can be read or written; the protocol confines paths to
/// no directory, and the host holding the device token is trusted with the
/// guest. Paths must be absolute.
///
/// Ownership: when the agent runs as root and the target's directory belongs
/// to another user (a home folder, say), the finished file is given to that
/// directory's owner and group, so a file pushed into `~/Downloads` belongs
/// to the user and not to root. Elsewhere it stays root's.
///
/// An upload goes to a hidden temporary file next to `path` (created
/// exclusively, mode 0600) and is renamed over `path` on the final chunk, so a
/// failed or abandoned upload never leaves a partial file at `path`. An upload
/// belongs to the host connection that started it: when that connection ends
/// its temporary file is removed (the protocol carries nothing over between
/// connections except a finished `push_file`).
public final class FileTransfer: @unchecked Sendable {
    /// Largest raw chunk either way (1 MiB, per the protocol).
    public static let maxChunk = 1_048_576
    /// Marks the temporary files of unfinished uploads.
    public static let tempMarker = ".devicelab-upload-"

    public let maxChunk: Int
    /// An optional cap on a pushed file's total size; nil means no cap beyond
    /// the disk's.
    public let maxFileSize: Int?

    private struct Upload {
        var session: Int
        var tempPath: String
        var fd: Int32
        var size: Int
    }

    private let lock = NSLock()
    private var uploads: [String: Upload] = [:]

    public init(maxChunk: Int = FileTransfer.maxChunk, maxFileSize: Int? = nil) {
        self.maxChunk = maxChunk
        self.maxFileSize = maxFileSize
    }

    deinit { abortAll() }

    /// Whether a host connection has an unfinished upload.
    public func hasUpload(session: Int) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return uploads.values.contains { $0.session == session }
    }

    /// Paths with an unfinished upload (for tests and logs).
    public var pendingUploads: [String] {
        lock.lock()
        defer { lock.unlock() }
        return uploads.keys.sorted()
    }

    // MARK: push_file

    public func push(_ params: [String: JSONValue], session: Int) throws -> JSONValue {
        let path = try Self.absolutePath(params)
        guard let offset = params["offset"]?.intValue, offset >= 0 else {
            throw ProtocolError(.badParams, "offset must be a non-negative integer")
        }
        guard let b64 = params["data_b64"]?.stringValue else {
            throw ProtocolError(.badParams, "data_b64 must be a base64 string")
        }
        // A chunk's base64 is 4/3 of its size; refuse an oversized one before decoding it.
        if b64.utf8.count > (maxChunk + 2) / 3 * 4 + 4 {
            throw ProtocolError(.badParams, "a chunk may hold at most \(maxChunk) bytes")
        }
        guard let data = Data(base64Encoded: b64) else {
            throw ProtocolError(.badParams, "data_b64 is not valid base64")
        }
        if data.count > maxChunk {
            throw ProtocolError(.badParams, "a chunk may hold at most \(maxChunk) bytes")
        }
        let isFinal: Bool
        switch params["final"] {
        case .some(.bool(let b)): isFinal = b
        case nil, .some(.null): isFinal = false
        default: throw ProtocolError(.badParams, "final must be a boolean")
        }
        var mode: mode_t = 0o644
        switch params["mode"] {
        case nil, .some(.null): break
        case .some(.int(let m)) where (0...0o7777).contains(m): mode = mode_t(m)
        default: throw ProtocolError(.badParams, "mode must be an integer between 0 and 0o7777")
        }

        lock.lock()
        defer { lock.unlock() }

        var upload: Upload
        if offset == 0 {
            // Starts the file, discarding an unfinished upload to the same path.
            if let old = uploads.removeValue(forKey: path) { Self.discard(old) }
            upload = try Self.begin(path: path, session: session)
        } else {
            guard let existing = uploads[path], existing.session == session else {
                throw ProtocolError(.badParams, "no upload to \(path) is in progress on this connection; start at offset 0")
            }
            guard existing.size == offset else {
                throw ProtocolError(.badParams, "offset \(offset) is not where the previous chunk ended (\(existing.size))")
            }
            upload = existing
        }

        if let maxFileSize, upload.size + data.count > maxFileSize {
            uploads.removeValue(forKey: path)
            Self.discard(upload)
            throw ProtocolError(.failed, "\(path) would exceed the \(maxFileSize)-byte file size limit")
        }
        do {
            try Self.writeAll(upload.fd, data)
        } catch {
            uploads.removeValue(forKey: path)
            Self.discard(upload)
            throw error
        }
        upload.size += data.count

        guard isFinal else {
            uploads[path] = upload
            return .object(["size": .int(upload.size)])
        }
        uploads.removeValue(forKey: path)
        Self.giveToDirectoryOwner(upload)
        guard fchmod(upload.fd, mode) == 0, fsync(upload.fd) == 0 else {
            let why = Self.lastError()
            Self.discard(upload)
            throw ProtocolError(.failed, "cannot finish \(path): \(why)")
        }
        _ = close(upload.fd)
        guard rename(upload.tempPath, path) == 0 else {
            let why = Self.lastError()
            _ = unlink(upload.tempPath)
            throw ProtocolError(.failed, "cannot write \(path): \(why)")
        }
        return .object(["size": .int(upload.size)])
    }

    /// Drops the unfinished uploads a host connection started.
    public func sessionClosed(_ session: Int) {
        lock.lock()
        defer { lock.unlock() }
        for (path, upload) in uploads where upload.session == session {
            uploads.removeValue(forKey: path)
            Self.discard(upload)
        }
    }

    /// Drops every unfinished upload (the daemon went away).
    public func abortAll() {
        lock.lock()
        defer { lock.unlock() }
        for upload in uploads.values { Self.discard(upload) }
        uploads.removeAll()
    }

    // MARK: pull_file

    public func pull(_ params: [String: JSONValue]) throws -> JSONValue {
        let path = try Self.absolutePath(params)
        guard let offset = params["offset"]?.intValue, offset >= 0 else {
            throw ProtocolError(.badParams, "offset must be a non-negative integer")
        }
        guard let length = params["length"]?.intValue, length >= 0 else {
            throw ProtocolError(.badParams, "length must be a non-negative integer")
        }
        let fd = open(path, O_RDONLY | O_CLOEXEC)
        guard fd >= 0 else { throw ProtocolError(.failed, "cannot read \(path): \(Self.lastError())") }
        defer { _ = close(fd) }
        var st = stat()
        guard fstat(fd, &st) == 0 else { throw ProtocolError(.failed, "cannot read \(path): \(Self.lastError())") }
        guard Int(st.st_mode) & Int(S_IFMT) == Int(S_IFREG) else {
            throw ProtocolError(.failed, "\(path) is not a regular file")
        }
        let size = Int(st.st_size)
        let want = max(0, min(length, maxChunk, size - offset))
        var bytes = [UInt8](repeating: 0, count: want)
        var got = 0
        while got < want {
            let n = bytes.withUnsafeMutableBytes { raw in
                pread(fd, raw.baseAddress! + got, want - got, off_t(offset + got))
            }
            if n < 0 && errno == EINTR { continue }
            if n < 0 { throw ProtocolError(.failed, "cannot read \(path): \(Self.lastError())") }
            if n == 0 { break }
            got += n
        }
        return .object([
            "data_b64": .string(Data(bytes[0..<got]).base64EncodedString()),
            "size": .int(size),
            "eof": .bool(offset + got >= size),
        ])
    }

    // MARK: helpers

    static func absolutePath(_ params: [String: JSONValue]) throws -> String {
        guard let path = params["path"]?.stringValue, path.hasPrefix("/"), !path.contains("\0") else {
            throw ProtocolError(.badParams, "path must be an absolute path")
        }
        if path.hasSuffix("/") {
            throw ProtocolError(.badParams, "path must name a file, not a directory")
        }
        return path
    }

    private static func begin(path: String, session: Int) throws -> Upload {
        let url = URL(fileURLWithPath: path)
        let dir = url.deletingLastPathComponent().path
        let name = url.lastPathComponent
        let random = UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased()
        let temp = (dir == "/" ? "" : dir) + "/.\(name)\(tempMarker)\(random)"
        let fd = open(temp, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
        guard fd >= 0 else {
            throw ProtocolError(.failed, "cannot write \(path): \(lastError())")
        }
        return Upload(session: session, tempPath: temp, fd: fd, size: 0)
    }

    /// Running as root, hands the file to the owner of the directory it is
    /// going into when that is not root.
    private static func giveToDirectoryOwner(_ upload: Upload) {
        guard geteuid() == 0 else { return }
        let dir = (upload.tempPath as NSString).deletingLastPathComponent
        var st = stat()
        guard stat(dir.isEmpty ? "/" : dir, &st) == 0, st.st_uid != 0 else { return }
        _ = fchown(upload.fd, st.st_uid, st.st_gid)
    }

    private static func discard(_ upload: Upload) {
        _ = close(upload.fd)
        _ = unlink(upload.tempPath)
    }

    private static func writeAll(_ fd: Int32, _ data: Data) throws {
        try data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
            guard let base = raw.baseAddress else { return }
            var offset = 0
            while offset < raw.count {
                let n = write(fd, base + offset, raw.count - offset)
                if n < 0 {
                    if errno == EINTR { continue }
                    throw ProtocolError(.failed, "write failed: \(lastError())")
                }
                offset += n
            }
        }
    }

    private static func lastError() -> String { String(cString: strerror(errno)) }
}

/// `push_file` and `pull_file` as the daemon serves them (DeviceLab
/// `guest-protocol.md`, "macOS guest internals": the root daemon serves what
/// needs no user session). Uploads are tied to their host connection.
public struct FileCapability: Capability {
    public let name = "files"
    public let transfer: FileTransfer

    public init(transfer: FileTransfer = FileTransfer()) {
        self.transfer = transfer
    }

    public var methods: [String: MethodHandler] {
        let transfer = self.transfer
        return ["pull_file": { params in try transfer.pull(params) }]
    }

    public var contextMethods: [String: ContextMethodHandler] {
        let transfer = self.transfer
        return ["push_file": { params, context in try transfer.push(params, session: context.connectionID) }]
    }

    public func connectionClosed(_ connectionID: Int) {
        transfer.sessionClosed(connectionID)
    }

    public func holdsState(connectionID: Int) -> Bool {
        transfer.hasUpload(session: connectionID)
    }
}
