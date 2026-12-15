"""Tests for agent/packaging/verify-pkg.py and the install scripts it checks.

They build product archives the way pkgbuild and productbuild lay them out (a xar holding a Distribution and a
component folder with PackageInfo, Bom, a gzip cpio Payload and Scripts), so they run on Linux:

    python3 -m unittest discover -s agent/packaging/tests
"""

from __future__ import annotations

import gzip
import hashlib
import importlib.util
import lzma
import re
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path
from xml.sax.saxutils import escape

PACKAGING = Path(__file__).resolve().parent.parent
AGENT = PACKAGING.parent

spec = importlib.util.spec_from_file_location("verify_pkg", PACKAGING / "verify-pkg.py")
verify_pkg = importlib.util.module_from_spec(spec)
sys.modules["verify_pkg"] = verify_pkg  # dataclasses look their module up
spec.loader.exec_module(verify_pkg)

VERSION = "1.2.3"
NAME = f"devicelab-guest-agent-{VERSION}-macos-universal.pkg"


# ---------------------------------------------------------------------------------------------------------------
# Fixture builders
# ---------------------------------------------------------------------------------------------------------------


def thin(cputype: int, filetype: int = 2) -> bytes:
    return struct.pack("<IiII", 0xFEEDFACF, cputype, 0, filetype) + b"\0" * 64


def macho(cputypes: tuple[int, ...] = (0x0100000C, 0x01000007), filetype: int = 2) -> bytes:
    """A fat file (what lipo makes) with one thin slice per cputype."""
    slices = [thin(c, filetype) for c in cputypes]
    head = struct.pack(">II", 0xCAFEBABE, len(slices))
    offset = 8 + 20 * len(slices)
    table, body = b"", b""
    for cpu, data in zip(cputypes, slices):
        table += struct.pack(">iIIII", cpu, 0, offset + len(body), len(data), 14)
        body += data
    return head + table + body


def cpio_odc(entries: list[tuple[str, int, int, bytes]]) -> bytes:
    """entries: (name as pkgbuild writes it, e.g. './usr', mode, uid, data)."""
    out = bytearray()
    for ino, (name, mode, uid, data) in enumerate([*entries, ("TRAILER!!!", 0, 0, b"")], start=1):
        raw = name.encode() + b"\0"
        out += b"070707" + b"%06o" * 7 % (0, ino if name != "TRAILER!!!" else 0, mode, uid, 0, 1, 0)
        out += b"%011o" % 0 + b"%06o" % len(raw) + b"%011o" % len(data) + raw + data
    return bytes(out)


def cpio_newc(entries: list[tuple[str, int, int, bytes]]) -> bytes:
    out = bytearray()
    for ino, (name, mode, uid, data) in enumerate([*entries, ("TRAILER!!!", 0, 0, b"")], start=1):
        raw = name.encode() + b"\0"
        fields = [ino, mode, uid, 0, 1, 0, len(data), 0, 0, 0, 0, len(raw), 0]
        out += b"070701" + b"".join(b"%08x" % f for f in fields) + raw
        out += b"\0" * (-len(out) % 4) + data
        out += b"\0" * (-len(out) % 4)
    return bytes(out)


def pbzx(data: bytes) -> bytes:
    chunk = lzma.compress(data, format=lzma.FORMAT_XZ)
    return b"pbzx" + struct.pack(">Q", 1 << 24) + struct.pack(">QQ", 0, len(chunk)) + chunk


DIR, FILE = 0o040000, 0o100000


def default_payload() -> list[tuple[str, int, int, bytes]]:
    plist_d = (PACKAGING / "dev.devicelab.guest-agent.plist").read_bytes()
    plist_a = (PACKAGING / "dev.devicelab.guest-session.plist").read_bytes()
    return [
        (".", DIR | 0o755, 0, b""),
        ("./Library", DIR | 0o755, 0, b""),
        ("./Library/LaunchAgents", DIR | 0o755, 0, b""),
        ("./Library/LaunchAgents/dev.devicelab.guest-session.plist", FILE | 0o644, 0, plist_a),
        ("./Library/LaunchDaemons", DIR | 0o755, 0, b""),
        ("./Library/LaunchDaemons/dev.devicelab.guest-agent.plist", FILE | 0o644, 0, plist_d),
        ("./usr", DIR | 0o755, 0, b""),
        ("./usr/local", DIR | 0o755, 0, b""),
        ("./usr/local/libexec", DIR | 0o755, 0, b""),
        ("./usr/local/libexec/devicelab", DIR | 0o755, 0, b""),
        ("./usr/local/libexec/devicelab/devicelab-guest-agent", FILE | 0o755, 0, macho()),
        ("./usr/local/libexec/devicelab/devicelab-guest-session", FILE | 0o755, 0, macho()),
    ]


def default_scripts() -> list[tuple[str, int, int, bytes]]:
    return [
        (".", DIR | 0o755, 0, b""),
        ("./postinstall", FILE | 0o755, 0, (PACKAGING / "scripts" / "postinstall").read_bytes()),
        ("./preinstall", FILE | 0o755, 0, (PACKAGING / "scripts" / "preinstall").read_bytes()),
    ]


def package_info(version: str = VERSION, identifier: str = "dev.devicelab.guest-agent", scripts: bool = True) -> bytes:
    body = '<scripts><preinstall file="./preinstall"/><postinstall file="./postinstall"/></scripts>' if scripts else ""
    return (
        f'<?xml version="1.0" encoding="utf-8"?>\n<pkg-info overwrite-permissions="true" relocatable="false" '
        f'identifier="{identifier}" postinstall-action="none" version="{version}" format-version="2" '
        f'generator-version="InstallCmds-861" install-location="/" auth="root">'
        f'<payload numberOfFiles="12" installKBytes="4"/>{body}</pkg-info>'
    ).encode()


def distribution(version: str = VERSION, component: str = "component.pkg") -> bytes:
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n<installer-gui-script minSpecVersion="2">'
        '<pkg-ref id="dev.devicelab.guest-agent"/><options customize="never" require-scripts="false"/>'
        '<choices-outline><line choice="default"><line choice="dev.devicelab.guest-agent"/></line></choices-outline>'
        '<choice id="default"/><choice id="dev.devicelab.guest-agent" visible="false">'
        '<pkg-ref id="dev.devicelab.guest-agent"/></choice>'
        f'<pkg-ref id="dev.devicelab.guest-agent" version="{version}" onConclusion="none">#{component}</pkg-ref>'
        "</installer-gui-script>"
    ).encode()


def xar(tree: dict, corrupt_toc_checksum: bool = False, corrupt_file: str | None = None) -> bytes:
    """tree: name -> bytes (a file, stored zlib-compressed unless it is a Payload or Scripts) or dict (a folder)."""
    heap = bytearray(20)  # the TOC's sha1 goes first
    ids = iter(range(1, 1000))

    def files_xml(node: dict, prefix: str) -> str:
        xml = ""
        for name, value in node.items():
            path = prefix + name
            if isinstance(value, dict):
                xml += f'<file id="{next(ids)}"><name>{escape(name)}</name><type>directory</type>'
                xml += files_xml(value, path + "/") + "</file>"
                continue
            if name in ("Payload", "Scripts"):
                stored, style = value, "application/octet-stream"
            else:
                stored, style = zlib.compress(value), "application/x-gzip"
            archived = hashlib.sha1(stored).hexdigest()
            if path == corrupt_file:
                stored = stored[:-1] + bytes([stored[-1] ^ 0xFF])
            offset = len(heap)
            heap.extend(stored)
            xml += (
                f'<file id="{next(ids)}"><name>{escape(name)}</name><type>file</type><data>'
                f"<length>{len(stored)}</length><offset>{offset}</offset><size>{len(value)}</size>"
                f'<encoding style="{style}"/>'
                f'<archived-checksum style="sha1">{archived}</archived-checksum>'
                f'<extracted-checksum style="sha1">{hashlib.sha1(value).hexdigest()}</extracted-checksum>'
                "</data></file>"
            )
        return xml

    toc = (
        '<?xml version="1.0" encoding="UTF-8"?>\n<xar><toc><creation-time>2026-12-14T00:00:00</creation-time>'
        '<checksum style="sha1"><offset>0</offset><size>20</size></checksum>'
        + files_xml(tree, "")
        + "</toc></xar>"
    ).encode()
    ctoc = zlib.compress(toc)
    digest = hashlib.sha1(ctoc).digest()
    if corrupt_toc_checksum:
        digest = bytes([digest[0] ^ 0xFF]) + digest[1:]
    heap[:20] = digest
    return b"xar!" + struct.pack(">HHQQI", 28, 1, len(ctoc), len(toc), 1) + ctoc + bytes(heap)


def product(
    payload: bytes | None = None,
    scripts: bytes | None = None,
    info: bytes | None = None,
    dist: bytes | None = None,
    **kwargs,
) -> bytes:
    component = {
        "Bom": b"BOMStore",
        "Payload": gzip.compress(cpio_odc(default_payload())) if payload is None else payload,
        "PackageInfo": package_info() if info is None else info,
        "Scripts": gzip.compress(cpio_odc(default_scripts())) if scripts is None else scripts,
    }
    return xar({"Distribution": distribution() if dist is None else dist, "component.pkg": component}, **kwargs)


class Case(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write(self, blob: bytes, name: str = NAME, sha: str | None = None) -> Path:
        pkg = self.dir / name
        pkg.write_bytes(blob)
        digest = hashlib.sha256(blob).hexdigest() if sha is None else sha
        pkg.with_name(name + ".sha256").write_text(f"{digest}  {name}\n")
        return pkg

    def errors(self, blob: bytes, version: str | None = VERSION, **kwargs) -> list[str]:
        return verify_pkg.verify(self.write(blob, **kwargs), version)

    def assertError(self, errors: list[str], pattern: str) -> None:
        self.assertTrue(any(re.search(pattern, e) for e in errors), f"no error matching {pattern!r} in {errors}")


# ---------------------------------------------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------------------------------------------


class GoodPackage(Case):
    def test_a_well_formed_package_passes(self) -> None:
        self.assertEqual(self.errors(product()), [])

    def test_version_defaults_to_the_name(self) -> None:
        self.assertEqual(self.errors(product(), version=None), [])

    def test_pbzx_xz_and_newc_payloads_are_read(self) -> None:
        self.assertEqual(self.errors(product(payload=pbzx(cpio_odc(default_payload())))), [])
        self.assertEqual(self.errors(product(payload=lzma.compress(cpio_newc(default_payload())))), [])

    def test_main_exit_codes(self) -> None:
        pkg = self.write(product())
        import contextlib
        import io

        for argv, code in (([str(pkg), "--version", VERSION], 0), ([str(pkg), "--version", "9.9.9"], 1)):
            old = sys.argv
            sys.argv = ["verify-pkg.py", *argv]
            try:
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(verify_pkg.main(), code)
            finally:
                sys.argv = old


class NameVersionAndChecksum(Case):
    def test_bad_name(self) -> None:
        self.assertError(self.errors(product(), name="devicelab-macos-guest-agent-1.2.3.pkg"), "not named")
        self.assertError(self.errors(product(), name="devicelab-guest-agent-1.2-macos-universal.pkg"), "not named")

    def test_version_mismatch_with_the_name(self) -> None:
        self.assertError(self.errors(product(), version="1.2.4"), r"version 1\.2\.3 .* is not 1\.2\.4")

    def test_version_mismatch_inside(self) -> None:
        errors = self.errors(product(info=package_info("1.2.4"), dist=distribution("1.2.4")))
        self.assertError(errors, r"PackageInfo version is '1\.2\.4'")
        self.assertError(errors, r"Distribution pkg-ref version is '1\.2\.4'")

    def test_missing_sha256_file(self) -> None:
        pkg = self.write(product())
        pkg.with_name(NAME + ".sha256").unlink()
        self.assertError(verify_pkg.verify(pkg, VERSION), "missing .*\\.sha256")

    def test_wrong_sha256(self) -> None:
        self.assertError(self.errors(product(), sha="0" * 64), "says 0{64}, the package is")

    def test_malformed_sha256_file(self) -> None:
        pkg = self.write(product())
        pkg.with_name(NAME + ".sha256").write_text(hashlib.sha256(pkg.read_bytes()).hexdigest() + "\n")
        self.assertError(verify_pkg.verify(pkg, VERSION), "must be '<sha256>  ")
        pkg.with_name(NAME + ".sha256").write_text(f"{hashlib.sha256(pkg.read_bytes()).hexdigest()}  other.pkg\n")
        self.assertError(verify_pkg.verify(pkg, VERSION), "must be '<sha256>  ")


class ArchiveIntegrity(Case):
    def test_not_a_xar(self) -> None:
        self.assertError(self.errors(b"PK\x03\x04 not a pkg"), "not a xar archive")

    def test_truncated(self) -> None:
        self.assertError(self.errors(product()[:200]), "cannot read it")

    def test_toc_checksum(self) -> None:
        self.assertError(self.errors(product(corrupt_toc_checksum=True)), "table of contents does not match")

    def test_file_checksum(self) -> None:
        self.assertError(self.errors(product(corrupt_file="component.pkg/Payload")), "Payload: does not match")

    def test_no_distribution(self) -> None:
        blob = xar({"component.pkg": {"PackageInfo": package_info(), "Payload": b"", "Scripts": b""}})
        self.assertError(self.errors(blob), "no Distribution")

    def test_bare_component_package_is_refused(self) -> None:
        # pkgbuild's output without productbuild: PackageInfo at the top level.
        blob = xar({"PackageInfo": package_info(), "Payload": gzip.compress(cpio_odc(default_payload()))})
        self.assertError(self.errors(blob), "no component package")

    def test_wrong_identifier(self) -> None:
        self.assertError(self.errors(product(info=package_info(identifier="com.example"))), "identifier is 'com.example'")

    def test_scripts_not_declared(self) -> None:
        self.assertError(self.errors(product(info=package_info(scripts=False))), "does not declare the preinstall")

    def test_distribution_points_elsewhere(self) -> None:
        self.assertError(self.errors(product(dist=distribution(component="other.pkg"))), "not #component.pkg")


class Payload(Case):
    def payload(self, entries) -> bytes:
        return product(payload=gzip.compress(cpio_odc(entries)))

    def test_missing_file(self) -> None:
        entries = [e for e in default_payload() if not e[0].endswith("devicelab-guest-session")]
        self.assertError(self.errors(self.payload(entries)), "missing /usr/local/libexec/devicelab/devicelab-guest-session")

    def test_extra_file(self) -> None:
        entries = [*default_payload(), ("./usr/local/libexec/devicelab/.DS_Store", FILE | 0o644, 0, b"x")]
        self.assertError(self.errors(self.payload(entries)), "unexpected entry .*\\.DS_Store")

    def test_extra_directory(self) -> None:
        entries = [*default_payload(), ("./usr/local/bin", DIR | 0o755, 0, b"")]
        self.assertError(self.errors(self.payload(entries)), "unexpected entry .*/usr/local/bin")

    def test_token_is_never_in_the_payload(self) -> None:
        for extra in (
            [("./Library/Application Support", DIR | 0o755, 0, b""),
             ("./Library/Application Support/DeviceLab", DIR | 0o700, 0, b""),
             ("./Library/Application Support/DeviceLab/guest-token", FILE | 0o600, 0, b"secret")],
            [("./Library/Application Support/DeviceLab", DIR | 0o700, 0, b"")],
        ):
            errors = self.errors(self.payload([*default_payload(), *extra]))
            self.assertError(errors, "token folder belongs to DeviceLab")

    def test_modes_and_owner(self) -> None:
        entries = [
            (n, (m & ~0o777) | 0o775, u, d) if n.endswith("devicelab-guest-agent") else
            (n, m, 501, d) if n.endswith("guest-session.plist") else (n, m, u, d)
            for n, m, u, d in default_payload()
        ]
        errors = self.errors(self.payload(entries))
        self.assertError(errors, "devicelab-guest-agent has mode 0775, expected 0755")
        self.assertError(errors, "guest-session.plist is owned by uid 501")

    def test_setuid_is_refused(self) -> None:
        entries = [(n, m | 0o4000, u, d) if n.endswith("devicelab-guest-agent") else (n, m, u, d)
                   for n, m, u, d in default_payload()]
        self.assertError(self.errors(self.payload(entries)), "mode 4755, expected 0755")

    def test_binary_must_be_a_universal_executable(self) -> None:
        for bad in (macho((0x0100000C,)), macho((0x01000007,)), macho(filetype=6), thin(0x0100000C), b"#!/bin/sh\n"):
            entries = [(n, m, u, bad) if n.endswith("devicelab-guest-session") else (n, m, u, d)
                       for n, m, u, d in default_payload()]
            self.assertError(self.errors(self.payload(entries)), "guest-session is not a universal")

    def test_plist_must_match_the_repository(self) -> None:
        entries = [(n, m, u, d.replace(b"vsock:7070", b"tcp:7070")) if n.endswith(".plist") else (n, m, u, d)
                   for n, m, u, d in default_payload()]
        self.assertError(self.errors(self.payload(entries)), "guest-agent.plist differs from agent/packaging")

    def test_symlink_in_place_of_a_file(self) -> None:
        entries = [(n, (m & 0o777) | 0o120000, u, b"/tmp/x") if n.endswith("guest-agent.plist") else (n, m, u, d)
                   for n, m, u, d in default_payload()]
        self.assertError(self.errors(self.payload(entries)), "guest-agent.plist is not a regular file")


class Scripts(Case):
    def scripts(self, entries) -> bytes:
        return product(scripts=gzip.compress(cpio_odc(entries)))

    def test_missing_script(self) -> None:
        entries = [e for e in default_scripts() if e[0] != "./postinstall"]
        self.assertError(self.errors(self.scripts(entries)), "missing postinstall")

    def test_changed_script(self) -> None:
        entries = [(n, m, u, d + b"\necho hi\n") if n == "./postinstall" else (n, m, u, d)
                   for n, m, u, d in default_scripts()]
        self.assertError(self.errors(self.scripts(entries)), "postinstall differs")

    def test_not_executable(self) -> None:
        entries = [(n, FILE | 0o644, u, d) if n == "./preinstall" else (n, m, u, d) for n, m, u, d in default_scripts()]
        self.assertError(self.errors(self.scripts(entries)), "preinstall is not executable")

    def test_extra_script(self) -> None:
        entries = [*default_scripts(), ("./helper.sh", FILE | 0o755, 0, b"#!/bin/sh\n")]
        self.assertError(self.errors(self.scripts(entries)), "unexpected install script helper.sh")


class InstallScriptsLeaveTheTokenAlone(unittest.TestCase):
    """DeviceLab copies the token into /Library/Application Support/DeviceLab/guest-token by hand (DL-8) before or
    after installing the package. The scripts may fix the folder's and file's owner and mode, never write the file."""

    TOKEN_RE = re.compile(r"guest-token|\$TOKEN_DIR|\$\{TOKEN_DIR\}|Application Support/DeviceLab")

    def test_scripts_only_test_chown_or_chmod_the_token(self) -> None:
        for name in ("preinstall", "postinstall"):
            text = (PACKAGING / "scripts" / name).read_text()
            for number, line in enumerate(text.splitlines(), start=1):
                code = line.split("#", 1)[0].strip()
                if not code or not self.TOKEN_RE.search(code):
                    continue
                with self.subTest(script=name, line=number):
                    self.assertNotRegex(code, r">", "redirects output into the token folder")
                    if "guest-token" in code:
                        self.assertRegex(
                            code,
                            r'^(if \[ -f "\$TOKEN_DIR/guest-token" \]; then|/usr/sbin/chown root:wheel "\$TOKEN_DIR/guest-token"|/bin/chmod 0600 "\$TOKEN_DIR/guest-token")$',
                            "touches the token file other than to test it or fix its owner and mode",
                        )
                    for verb in ("cp", "mv", "install", "touch", "tee", "rm", "ln", "dd", "printf", "echo", "cat"):
                        self.assertNotRegex(code, rf"(^|[/\s]){verb}\s", f"runs {verb} on the token folder")


class VersionFile(unittest.TestCase):
    def test_version_file_matches_agent_info(self) -> None:
        version = (AGENT / "VERSION").read_text().strip()
        self.assertRegex(version, r"^\d+\.\d+\.\d+$")
        health = (AGENT / "Sources" / "DeviceLabGuestAgent" / "Health.swift").read_text()
        match = re.search(r'static let version = "(.+)"', health)
        self.assertIsNotNone(match)
        self.assertEqual(match.group(1), version, "AgentInfo.version must equal agent/VERSION")


if __name__ == "__main__":
    unittest.main()
