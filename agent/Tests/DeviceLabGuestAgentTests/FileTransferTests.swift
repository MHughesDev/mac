import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

private func b64(_ s: String) -> JSONValue { .string(Data(s.utf8).base64EncodedString()) }

private func errorCode(_ body: () throws -> JSONValue) -> String? {
    do {
        _ = try body()
        return nil
    } catch let error as ProtocolError {
        return error.code.rawValue
    } catch {
        return "other"
    }
}

final class FileTransferTests: XCTestCase {
    private var dir = ""

    override func setUpWithError() throws {
        dir = FileManager.default.temporaryDirectory.appendingPathComponent("dlfiles-\(UUID().uuidString.prefix(8))").path
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(atPath: dir)
    }

    private func leftovers() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: dir).filter { $0.contains(FileTransfer.tempMarker) }
    }

    private func push(_ t: FileTransfer, _ path: String, offset: Int, _ data: String, final: Bool = false,
                      mode: Int? = nil, session: Int = 1) throws -> JSONValue {
        var params: [String: JSONValue] = [
            "path": .string(path), "offset": .int(offset), "data_b64": b64(data), "final": .bool(final),
        ]
        if let mode { params["mode"] = .int(mode) }
        return try t.push(params, session: session)
    }

    func testChunkedPushIsAtomic() throws {
        let t = FileTransfer()
        let path = dir + "/out.txt"
        XCTAssertEqual(try push(t, path, offset: 0, "hello ")["size"], .int(6))
        // Nothing at the path until the final chunk.
        XCTAssertFalse(FileManager.default.fileExists(atPath: path))
        XCTAssertEqual(try leftovers().count, 1)
        XCTAssertEqual(try push(t, path, offset: 6, "world", final: true, mode: 0o600)["size"], .int(11))
        XCTAssertEqual(try String(contentsOfFile: path, encoding: .utf8), "hello world")
        let attrs = try FileManager.default.attributesOfItem(atPath: path)
        XCTAssertEqual((attrs[.posixPermissions] as? NSNumber)?.intValue, 0o600)
        XCTAssertEqual(try leftovers(), [])
        XCTAssertEqual(t.pendingUploads, [])
    }

    func testDefaultModeIs0644AndReplacesAnExistingFile() throws {
        let t = FileTransfer()
        let path = dir + "/replace.txt"
        try "old".write(toFile: path, atomically: false, encoding: .utf8)
        _ = try push(t, path, offset: 0, "new", final: true)
        XCTAssertEqual(try String(contentsOfFile: path, encoding: .utf8), "new")
        let attrs = try FileManager.default.attributesOfItem(atPath: path)
        XCTAssertEqual((attrs[.posixPermissions] as? NSNumber)?.intValue, 0o644)
    }

    func testEmptyFile() throws {
        let t = FileTransfer()
        let path = dir + "/empty"
        XCTAssertEqual(try push(t, path, offset: 0, "", final: true)["size"], .int(0))
        XCTAssertEqual(try Data(contentsOf: URL(fileURLWithPath: path)).count, 0)
    }

    func testWrongOffsetIsBadParamsAndKeepsTheUpload() throws {
        let t = FileTransfer()
        let path = dir + "/f"
        _ = try push(t, path, offset: 0, "abc")
        XCTAssertEqual(errorCode { try self.push(t, path, offset: 2, "x") }, "bad_params")
        XCTAssertEqual(errorCode { try self.push(t, path, offset: 4, "x") }, "bad_params")
        XCTAssertEqual(try push(t, path, offset: 3, "d", final: true)["size"], .int(4))
        XCTAssertEqual(try String(contentsOfFile: path, encoding: .utf8), "abcd")
    }

    func testContinuingWithoutAnUploadIsBadParams() {
        let t = FileTransfer()
        XCTAssertEqual(errorCode { try self.push(t, self.dir + "/never", offset: 5, "x") }, "bad_params")
    }

    func testOffsetZeroRestartsAndDiscardsTheUnfinishedUpload() throws {
        let t = FileTransfer()
        let path = dir + "/restart"
        _ = try push(t, path, offset: 0, "first attempt")
        _ = try push(t, path, offset: 0, "second")
        XCTAssertEqual(try leftovers().count, 1)
        _ = try push(t, path, offset: 6, "!", final: true)
        XCTAssertEqual(try String(contentsOfFile: path, encoding: .utf8), "second!")
        XCTAssertEqual(try leftovers(), [])
    }

    func testUploadsBelongToTheirConnection() throws {
        let t = FileTransfer()
        let path = dir + "/owned"
        _ = try push(t, path, offset: 0, "abc", session: 1)
        // Another host connection cannot continue it...
        XCTAssertEqual(errorCode { try self.push(t, path, offset: 3, "d", session: 2) }, "bad_params")
        // ...and when its own connection ends, it is discarded.
        t.sessionClosed(1)
        XCTAssertEqual(try leftovers(), [])
        XCTAssertFalse(FileManager.default.fileExists(atPath: path))
        XCTAssertEqual(errorCode { try self.push(t, path, offset: 3, "d", session: 1) }, "bad_params")
    }

    func testChunkLimit() throws {
        let t = FileTransfer(maxChunk: 4)
        let path = dir + "/limit"
        XCTAssertEqual(errorCode { try self.push(t, path, offset: 0, "12345") }, "bad_params")
        _ = try push(t, path, offset: 0, "1234")
        XCTAssertEqual(try push(t, path, offset: 4, "5678", final: true)["size"], .int(8))
    }

    func testFileSizeLimitDiscardsTheUpload() throws {
        let t = FileTransfer(maxFileSize: 5)
        let path = dir + "/big"
        _ = try push(t, path, offset: 0, "1234")
        XCTAssertEqual(errorCode { try self.push(t, path, offset: 4, "56", final: true) }, "failed")
        XCTAssertEqual(try leftovers(), [])
        XCTAssertFalse(FileManager.default.fileExists(atPath: path))
    }

    func testPathRules() {
        let t = FileTransfer()
        for path in ["relative.txt", "", dir + "/"] {
            XCTAssertEqual(errorCode { try self.push(t, path, offset: 0, "x", final: true) }, "bad_params", path)
            XCTAssertEqual(errorCode { try t.pull(["path": .string(path), "offset": .int(0), "length": .int(1)]) }, "bad_params", path)
        }
        // Parent directories must exist.
        XCTAssertEqual(errorCode { try self.push(t, self.dir + "/no/such/dir/f", offset: 0, "x", final: true) }, "failed")
    }

    func testBadPushParams() {
        let t = FileTransfer()
        let path = JSONValue.string(dir + "/p")
        let cases: [[String: JSONValue]] = [
            ["path": path, "data_b64": b64("x")],
            ["path": path, "offset": .int(-1), "data_b64": b64("x")],
            ["path": path, "offset": .int(0)],
            ["path": path, "offset": .int(0), "data_b64": .string("not base64!")],
            ["path": path, "offset": .int(0), "data_b64": b64("x"), "final": .string("yes")],
            ["path": path, "offset": .int(0), "data_b64": b64("x"), "final": .bool(true), "mode": .int(0o10000)],
        ]
        for params in cases {
            XCTAssertEqual(errorCode { try t.push(params, session: 1) }, "bad_params", "\(params)")
        }
    }

    func testPullInChunks() throws {
        let t = FileTransfer(maxChunk: 4)
        let path = dir + "/read.bin"
        let bytes = Data([0, 1, 2, 3, 4, 5, 6, 7, 8, 9])
        try bytes.write(to: URL(fileURLWithPath: path))
        var got = Data()
        var offset = 0
        var chunks = 0
        while true {
            // Ask for more than the chunk limit; the guest sends fewer.
            let r = try t.pull(["path": .string(path), "offset": .int(offset), "length": .int(100)])
            let data = try XCTUnwrap(Data(base64Encoded: try XCTUnwrap(r["data_b64"]?.stringValue)))
            XCTAssertLessThanOrEqual(data.count, 4)
            XCTAssertEqual(r["size"], .int(10))
            got.append(data)
            offset += data.count
            chunks += 1
            if r["eof"] == .bool(true) { break }
            XCTAssertLessThan(chunks, 10)
        }
        XCTAssertEqual(got, bytes)
        XCTAssertEqual(chunks, 3)
        // Past the end: empty and eof.
        let past = try t.pull(["path": .string(path), "offset": .int(50), "length": .int(4)])
        XCTAssertEqual(past["data_b64"], .string(""))
        XCTAssertEqual(past["eof"], .bool(true))
    }

    func testPullErrors() {
        let t = FileTransfer()
        XCTAssertEqual(errorCode { try t.pull(["path": .string(self.dir + "/missing"), "offset": .int(0), "length": .int(1)]) }, "failed")
        XCTAssertEqual(errorCode { try t.pull(["path": .string(self.dir), "offset": .int(0), "length": .int(1)]) }, "failed")
        XCTAssertEqual(errorCode { try t.pull(["path": .string(self.dir + "/x"), "offset": .int(0)]) }, "bad_params")
        XCTAssertEqual(errorCode { try t.pull(["path": .string(self.dir + "/x"), "offset": .int(-1), "length": .int(1)]) }, "bad_params")
    }

    func testAsRootAPushedFileBelongsToTheDirectoryOwner() throws {
        try XCTSkipUnless(geteuid() == 0, "needs root")
        let t = FileTransfer()
        let userDir = dir + "/home"
        try FileManager.default.createDirectory(atPath: userDir, withIntermediateDirectories: true)
        XCTAssertEqual(chown(userDir, 4242, 4343), 0)
        _ = try push(t, userDir + "/mine", offset: 0, "x", final: true, mode: 0o640)
        var st = stat()
        XCTAssertEqual(stat(userDir + "/mine", &st), 0)
        XCTAssertEqual(st.st_uid, 4242)
        XCTAssertEqual(st.st_gid, 4343)
        XCTAssertEqual(Int(st.st_mode) & 0o7777, 0o640)
        // A root-owned directory keeps root's ownership.
        _ = try push(t, dir + "/roots", offset: 0, "x", final: true)
        XCTAssertEqual(stat(dir + "/roots", &st), 0)
        XCTAssertEqual(st.st_uid, 0)
    }
}
