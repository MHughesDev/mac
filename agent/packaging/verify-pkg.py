#!/usr/bin/env python3
"""Checks a guest agent release package before it is published, or the same package after a download.

Usage: agent/packaging/verify-pkg.py <devicelab-guest-agent-<version>-macos-universal.pkg> [--version X.Y.Z] [--no-sidecar]

Reads the product archive itself (xar, with its gzip or pbzx cpio payload), so it runs on Linux as well as macOS,
and checks:

- the file is named devicelab-guest-agent-<MAJOR.MINOR.PATCH>-macos-universal.pkg, and the version is --version if given;
- the .sha256 next to it reads '<sha256>  <name>.pkg' and matches the file;
- the xar table of contents and every file's archived checksum are intact;
- the archive holds one component package, dev.devicelab.guest-agent, of that version, installed at /, with a
  preinstall and a postinstall script, and the Distribution refers to it;
- its payload is exactly the install layout in agent/README.md: the daemon and the session helper in
  /usr/local/libexec/devicelab (universal arm64 + x86_64 Mach-O executables, mode 0755), the LaunchDaemon and LaunchAgent plists
  (mode 0644, byte for byte the ones in agent/packaging), all owned by root, plus their parent folders;
- nothing in the payload is under /Library/Application Support/DeviceLab: the token there belongs to DeviceLab,
  and the package must never create or replace it;
- the scripts are byte for byte agent/packaging/scripts/preinstall and postinstall, and executable.

Standard library only.
"""

from __future__ import annotations

import argparse
import bz2
import gzip
import hashlib
import lzma
import re
import struct
import sys
import xml.etree.ElementTree as ET
import zlib
from dataclasses import dataclass
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent
NAME_RE = re.compile(r"^devicelab-guest-agent-(\d+\.\d+\.\d+)-macos-universal$")
IDENTIFIER = "dev.devicelab.guest-agent"
TOKEN_DIR = "Library/Application Support/DeviceLab"

# Payload path (relative to /) -> (mode, the repository file it must equal, or None for a binary).
EXPECTED_FILES: dict[str, tuple[int, Path | None]] = {
    "usr/local/libexec/devicelab/devicelab-guest-agent": (0o755, None),
    "usr/local/libexec/devicelab/devicelab-guest-session": (0o755, None),
    "Library/LaunchDaemons/dev.devicelab.guest-agent.plist": (0o644, PACKAGING / "dev.devicelab.guest-agent.plist"),
    "Library/LaunchAgents/dev.devicelab.guest-session.plist": (0o644, PACKAGING / "dev.devicelab.guest-session.plist"),
}
EXPECTED_SCRIPTS = {
    "preinstall": PACKAGING / "scripts" / "preinstall",
    "postinstall": PACKAGING / "scripts" / "postinstall",
}

S_IFMT, S_IFDIR, S_IFREG = 0o170000, 0o040000, 0o100000
MH_MAGIC_64 = 0xFEEDFACF
CPU_TYPE_ARM64 = 0x0100000C
CPU_TYPE_X86_64 = 0x01000007
FAT_MAGIC = 0xCAFEBABE
MH_EXECUTE = 2


class PkgError(Exception):
    """The archive, or a part of it, cannot be read."""


READ_ERRORS = (PkgError, OSError, EOFError, ValueError, zlib.error, lzma.LZMAError)


# ---------------------------------------------------------------------------------------------------------------
# xar
# ---------------------------------------------------------------------------------------------------------------

XAR_MAGIC = b"xar!"
XAR_HASHES = {0: None, 1: "sha1", 2: "md5"}


@dataclass
class XarFile:
    path: str
    type: str
    data: bytes | None  # extracted contents of a regular file


def _hash(name: str | None, data: bytes) -> str | None:
    if not name:
        return None
    try:
        return hashlib.new(name.lower().replace("-", ""), data).hexdigest()
    except ValueError:
        return None


def _decode(data: bytes, style: str) -> bytes:
    if style in ("", "application/octet-stream"):
        return data
    if style == "application/x-gzip":  # xar's name for zlib
        try:
            return zlib.decompress(data)
        except zlib.error:
            return gzip.decompress(data)
    if style == "application/x-bzip2":
        return bz2.decompress(data)
    if style in ("application/x-xz", "application/x-lzma"):
        return lzma.decompress(data)
    raise PkgError(f"unknown xar encoding {style!r}")


def read_xar(blob: bytes, errors: list[str]) -> list[XarFile]:
    if len(blob) < 28 or blob[:4] != XAR_MAGIC:
        raise PkgError("not a xar archive (a .pkg made by productbuild is one)")
    header_size, _version, toc_len, _toc_raw_len, alg = struct.unpack(">HHQQI", blob[4:28])
    if alg == 3:  # the algorithm is named after the fixed header
        alg_name = blob[28:header_size].split(b"\0", 1)[0].decode("ascii", "replace")
    else:
        alg_name = XAR_HASHES.get(alg)
    toc_blob = blob[header_size : header_size + toc_len]
    if len(toc_blob) != toc_len:
        raise PkgError("truncated xar table of contents")
    try:
        toc = ET.fromstring(zlib.decompress(toc_blob))
    except (zlib.error, ET.ParseError) as exc:
        raise PkgError(f"unreadable xar table of contents: {exc}") from exc
    heap = header_size + toc_len

    checksum = toc.find("toc/checksum")
    if checksum is not None and alg_name:
        offset, size = int(checksum.findtext("offset", "0")), int(checksum.findtext("size", "0"))
        stored = blob[heap + offset : heap + offset + size].hex()
        actual = _hash(alg_name, toc_blob)
        if actual is not None and stored != actual:
            errors.append("the xar table of contents does not match its checksum (the file is damaged)")

    files: list[XarFile] = []

    def walk(element: ET.Element, prefix: str) -> None:
        for node in element.findall("file"):
            name = node.findtext("name", "")
            path = f"{prefix}{name}"
            kind = node.findtext("type", "file")
            data = None
            data_node = node.find("data")
            if kind == "file" and data_node is not None:
                offset = int(data_node.findtext("offset", "0"))
                length = int(data_node.findtext("length", "0"))
                raw = blob[heap + offset : heap + offset + length]
                if len(raw) != length:
                    raise PkgError(f"{path}: truncated")
                archived = data_node.find("archived-checksum")
                if archived is not None:
                    actual = _hash(archived.get("style"), raw)
                    if actual is not None and actual != (archived.text or "").strip().lower():
                        errors.append(f"{path}: does not match its archived checksum (the file is damaged)")
                encoding = data_node.find("encoding")
                data = _decode(raw, encoding.get("style", "") if encoding is not None else "")
            elif kind == "file":
                data = b""
            files.append(XarFile(path, kind, data))
            walk(node, f"{path}/")

    walk(toc.find("toc") if toc.find("toc") is not None else toc, "")
    return files


# ---------------------------------------------------------------------------------------------------------------
# Payload: gzip (or pbzx, bzip2, xz) compressed cpio
# ---------------------------------------------------------------------------------------------------------------


@dataclass
class CpioEntry:
    path: str  # relative, without the leading "./"
    mode: int
    uid: int
    gid: int
    data: bytes


def decompress_payload(data: bytes) -> bytes:
    if data[:2] == b"\x1f\x8b":
        return gzip.decompress(data)
    if data[:4] == b"pbzx":
        return _pbzx(data)
    if data[:3] == b"BZh":
        return bz2.decompress(data)
    if data[:6] == b"\xfd7zXZ\x00":
        return lzma.decompress(data)
    if data[:6] in (b"070707", b"070701", b"070702"):
        return data
    raise PkgError("payload is neither gzip, pbzx, bzip2, xz nor plain cpio")


def _pbzx(data: bytes) -> bytes:
    out, pos = bytearray(), 12  # magic, then the uncompressed chunk size
    while pos + 16 <= len(data):
        _flags, length = struct.unpack(">QQ", data[pos : pos + 16])
        pos += 16
        chunk = data[pos : pos + length]
        pos += length
        out += lzma.decompress(chunk) if chunk[:6] == b"\xfd7zXZ\x00" else chunk
    return bytes(out)


def read_cpio(data: bytes) -> list[CpioEntry]:
    entries, pos = [], 0
    while pos < len(data):
        magic = data[pos : pos + 6]
        if magic == b"070707":  # odc: octal fields, no padding
            head = data[pos : pos + 76]
            if len(head) < 76:
                raise PkgError("truncated cpio header")
            mode, uid, gid = (int(head[i : i + 6], 8) for i in (18, 24, 30))
            namesize, filesize = int(head[59:65], 8), int(head[65:76], 8)
            name_at = pos + 76
            data_at = name_at + namesize
            end = data_at + filesize
        elif magic in (b"070701", b"070702"):  # newc: hex fields, 4-byte aligned
            head = data[pos : pos + 110]
            if len(head) < 110:
                raise PkgError("truncated cpio header")
            fields = [int(head[6 + 8 * i : 14 + 8 * i], 16) for i in range(13)]
            mode, uid, gid, filesize, namesize = fields[1], fields[2], fields[3], fields[6], fields[11]
            name_at = pos + 110
            data_at = (name_at + namesize + 3) & ~3
            end = (data_at + filesize + 3) & ~3
        else:
            raise PkgError(f"bad cpio header at byte {pos}")
        name = data[name_at : name_at + namesize].rstrip(b"\0").decode("utf-8", "replace")
        if name == "TRAILER!!!":
            break
        body = data[data_at : data_at + filesize]
        if len(body) != filesize:
            raise PkgError(f"{name}: truncated in the cpio archive")
        path = name[2:] if name.startswith("./") else name.lstrip("/")
        entries.append(CpioEntry("" if path == "." else path, mode, uid, gid, body))
        pos = end
    return entries


# ---------------------------------------------------------------------------------------------------------------
# Checks
# ---------------------------------------------------------------------------------------------------------------


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _thin_executable(data: bytes) -> int | None:
    """The cputype of a 64-bit Mach-O executable, else None."""
    if len(data) < 16:
        return None
    magic, cputype, _subtype, filetype = struct.unpack("<IiII", data[:16])
    return cputype if magic == MH_MAGIC_64 and filetype == MH_EXECUTE else None


def is_universal_executable(data: bytes) -> bool:
    """A fat file whose slices are 64-bit executables for exactly arm64 and x86_64 (what lipo makes)."""
    if len(data) < 8:
        return False
    magic, count = struct.unpack(">II", data[:8])
    if magic != FAT_MAGIC or count == 0 or len(data) < 8 + 20 * count:
        return False
    cpus = set()
    for i in range(count):
        cputype, _sub, offset, size, _align = struct.unpack(">iIIII", data[8 + 20 * i : 28 + 20 * i])
        cpu = _thin_executable(data[offset : offset + size])
        if cpu != cputype:
            return False
        cpus.add(cputype)
    return cpus == {CPU_TYPE_ARM64, CPU_TYPE_X86_64}


def verify(pkg: Path, version: str | None, sidecar: bool = True) -> list[str]:
    errors: list[str] = []
    stem = pkg.name.removesuffix(".pkg")
    match = NAME_RE.match(stem)
    if not pkg.name.endswith(".pkg") or not match:
        return [f"{pkg.name}: not named devicelab-guest-agent-<MAJOR.MINOR.PATCH>-macos-universal.pkg"]
    if version and match.group(1) != version:
        errors.append(f"package version {match.group(1)} (from its name) is not {version}")
    version = version or match.group(1)

    sums = pkg.with_name(pkg.name + ".sha256")
    if not sidecar:
        pass  # the release publishes SHA256SUMS instead, which the release check verifies
    elif not sums.is_file():
        errors.append(f"missing {sums.name}")
    else:
        text = sums.read_text()
        fields = text.split()
        actual = sha256_of(pkg)
        if len(fields) != 2 or fields[1].lstrip("*") != pkg.name or not re.fullmatch(r"[0-9a-fA-F]{64}", fields[0]):
            errors.append(f"{sums.name} must be '<sha256>  {pkg.name}', got {text.strip()!r}")
        elif fields[0].lower() != actual:
            errors.append(f"{sums.name} says {fields[0]}, the package is {actual}")

    try:
        files = read_xar(pkg.read_bytes(), errors)
        errors += check_product(files, version)
    except READ_ERRORS as exc:
        errors.append(f"{pkg.name}: cannot read it: {exc}")
    return errors


def check_product(files: list[XarFile], version: str) -> list[str]:
    errors: list[str] = []
    by_path = {f.path: f for f in files}
    infos = [f for f in files if f.path.endswith("/PackageInfo") and f.path.count("/") == 1]
    if not infos:
        return ["no component package (a folder with a PackageInfo) in the product archive"]
    if len(infos) != 1:
        return [f"expected one component package, found {sorted(f.path for f in infos)}"]
    component = infos[0].path.split("/", 1)[0]

    distribution = by_path.get("Distribution")
    if distribution is None or distribution.data is None:
        errors.append("no Distribution in the product archive (build it with productbuild)")
    else:
        errors += check_distribution(distribution.data, component, version)

    errors += check_package_info(infos[0].data or b"", version)

    payload = by_path.get(f"{component}/Payload")
    if payload is None or payload.data is None:
        errors.append(f"{component}: no Payload")
    else:
        try:
            errors += check_payload(read_cpio(decompress_payload(payload.data)))
        except READ_ERRORS as exc:
            errors.append(f"{component}/Payload: cannot read it: {exc}")

    scripts = by_path.get(f"{component}/Scripts")
    if scripts is None or scripts.data is None:
        errors.append(f"{component}: no Scripts (preinstall and postinstall)")
    else:
        try:
            errors += check_scripts(read_cpio(decompress_payload(scripts.data)))
        except READ_ERRORS as exc:
            errors.append(f"{component}/Scripts: cannot read it: {exc}")
    return errors


def check_distribution(data: bytes, component: str, version: str) -> list[str]:
    try:
        root = ET.fromstring(data)
    except ET.ParseError as exc:
        return [f"Distribution does not parse: {exc}"]
    refs = [r for r in root.iter("pkg-ref") if r.get("id") == IDENTIFIER]
    if not refs:
        return [f"Distribution has no pkg-ref for {IDENTIFIER}"]
    errors = []
    for ref in refs:
        if ref.get("version") not in (None, version):
            errors.append(f"Distribution pkg-ref version is {ref.get('version')!r}, expected {version!r}")
    targets = {(r.text or "").strip() for r in refs} - {""}
    if targets and f"#{component}" not in targets:
        errors.append(f"Distribution installs {sorted(targets)}, not #{component}")
    return errors


def check_package_info(data: bytes, version: str) -> list[str]:
    try:
        info = ET.fromstring(data)
    except ET.ParseError as exc:
        return [f"PackageInfo does not parse: {exc}"]
    errors = []
    want = {"identifier": IDENTIFIER, "version": version, "install-location": "/"}
    for key, value in want.items():
        if info.get(key) != value:
            errors.append(f"PackageInfo {key} is {info.get(key)!r}, expected {value!r}")
    declared = {child.tag: child.get("file") for child in info.findall("scripts/*")}
    for script in EXPECTED_SCRIPTS:
        if declared.get(script) not in (script, f"./{script}"):
            errors.append(f"PackageInfo does not declare the {script} script")
    return errors


def _parents(path: str):
    parts = path.split("/")
    for i in range(1, len(parts)):
        yield "/".join(parts[:i])


def check_payload(entries: list[CpioEntry]) -> list[str]:
    errors: list[str] = []
    allowed_dirs = {""} | {p for f in EXPECTED_FILES for p in _parents(f)}
    seen: dict[str, CpioEntry] = {}
    for entry in entries:
        if entry.path in seen:
            errors.append(f"payload lists /{entry.path} twice")
        seen[entry.path] = entry
        if entry.path == TOKEN_DIR or entry.path.startswith(TOKEN_DIR + "/"):
            errors.append(
                f"payload installs /{entry.path}: the token folder belongs to DeviceLab, the package must not "
                "create or replace anything in it"
            )
            continue
        kind = entry.mode & S_IFMT
        if entry.path in EXPECTED_FILES:
            continue
        if kind == S_IFDIR and entry.path in allowed_dirs:
            continue
        errors.append(f"unexpected entry in the payload: /{entry.path}")

    for path, (mode, source) in EXPECTED_FILES.items():
        entry = seen.get(path)
        if entry is None:
            errors.append(f"payload is missing /{path}")
            continue
        if entry.mode & S_IFMT != S_IFREG:
            errors.append(f"/{path} is not a regular file")
            continue
        if entry.mode & 0o7777 != mode:
            errors.append(f"/{path} has mode {entry.mode & 0o7777:04o}, expected {mode:04o}")
        if entry.uid != 0:
            errors.append(f"/{path} is owned by uid {entry.uid}, expected root (pkgbuild --ownership recommended)")
        if source is None:
            if not is_universal_executable(entry.data):
                errors.append(f"/{path} is not a universal (arm64 + x86_64) Mach-O executable")
        elif entry.data != source.read_bytes():
            errors.append(f"/{path} differs from agent/packaging/{source.relative_to(PACKAGING)}")
    return errors


def check_scripts(entries: list[CpioEntry]) -> list[str]:
    errors = []
    found = {e.path: e for e in entries if e.mode & S_IFMT == S_IFREG}
    for name in sorted(set(found) - set(EXPECTED_SCRIPTS)):
        errors.append(f"unexpected install script {name}")
    for name, source in EXPECTED_SCRIPTS.items():
        entry = found.get(name)
        if entry is None:
            errors.append(f"install scripts are missing {name}")
            continue
        if entry.mode & 0o111 != 0o111:
            errors.append(f"install script {name} is not executable (mode {entry.mode & 0o7777:04o})")
        if entry.data != source.read_bytes():
            errors.append(f"install script {name} differs from agent/packaging/scripts/{name}")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("pkg", type=Path)
    parser.add_argument("--no-sidecar", action="store_true", help="do not require the .sha256 file next to the package (the release's SHA256SUMS covers it)")
    parser.add_argument("--version", help="the version the package must carry (default: the one in its name)")
    args = parser.parse_args()
    errors = verify(args.pkg, args.version, sidecar=not args.no_sidecar)
    for error in errors:
        print(f"verify-pkg: {error}", file=sys.stderr)
    if not errors:
        print(f"verify-pkg: {args.pkg.name} OK")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
