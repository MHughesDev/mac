"""Regression cases for the package smoke check. No VM, QEMU or Apple runtime needed."""
import io
import json
import unittest
from unittest.mock import Mock

import smoke_headless as smoke


def hello(backend="qemu"):
    vz = backend == "vz"
    return {
        "protocol": smoke.PROTOCOL,
        "emulator": {"name": "macos-emulator", "version": "1.0.0", "backend": backend},
        "images": [{"arch": "arm64" if vz else "x86_64", "os": {"family": "macos"}}],
        "screens": ["frames" if vz else "rfb"],
    }


def reply(value, tail=b""):
    stream = Mock()
    stream.readline.return_value = json.dumps(value).encode() + b"\n"
    stream.read.return_value = tail
    return stream


class SmokeTests(unittest.TestCase):
    def test_ready_must_be_loopback_with_an_integer_port(self):
        ready = {"protocol": smoke.PROTOCOL, "host": "127.0.0.1", "port": 12345}
        self.assertEqual(smoke.ready_port(ready), 12345)
        for change in ({"host": "localhost"}, {"protocol": "other"},
                       {"port": True}, {"port": 0}, {"port": 65536}, {"port": "12345"}):
            with self.subTest(change=change), self.assertRaises(smoke.SmokeFailure):
                smoke.ready_port({**ready, **change})

    def test_line_framing(self):
        self.assertEqual(smoke.read_message(io.BytesIO(b'{"id":3}\r\n')), {"id": 3})
        for line in (b"", b"{}", b"[]\n", b"bad\n", b"\xff\n", b" " * smoke.MAX_MESSAGE + b"{}\n"):
            with self.assertRaises(smoke.SmokeFailure):
                smoke.read_message(io.BytesIO(line))

    def test_catalog_matches_live_build(self):
        for backend in ("qemu", "vz"):
            self.assertEqual(smoke.check_hello(hello(backend), "1.0.0"), backend)
        good = hello()
        for change in ({"protocol": "other"}, {"images": []}, {"images": [None]},
                       {"images": [{"arch": "x86_64", "os": {"family": "ios"}}]},
                       {"screens": ["frames"]}, {"images": hello("vz")["images"]},
                       {"emulator": {**good["emulator"], "name": "ios-emulator"}},
                       {"emulator": {**good["emulator"], "version": "old"}}):
            with self.subTest(change=change), self.assertRaises(smoke.SmokeFailure):
                smoke.check_hello({**good, **change}, "1.0.0")

    def test_refusal_must_be_unauthorized_then_eof(self):
        denied = {"id": 1, "error": {"code": "unauthorized"}}
        smoke.request(reply(denied), 1, "hello", {}, refused=True)
        for stream in (reply(denied, b"x"), reply({"id": 1, "result": {}}),
                       reply({**denied, "result": {}}), reply({"id": 1, "error": {"code": "failed"}})):
            with self.assertRaises(smoke.SmokeFailure):
                smoke.request(stream, 1, "hello", {}, refused=True)

    def test_reply_must_belong_to_request_and_not_expose_payload(self):
        for response in ({"id": 2, "result": {}}, {"id": True, "result": {}},
                         {"id": 1, "error": {"message": "private-marker"}, "result": {}}):
            with self.assertRaises(smoke.SmokeFailure) as failure:
                smoke.request(reply(response), 1, "list", {})
            self.assertNotIn("private-marker", str(failure.exception))


if __name__ == "__main__":
    unittest.main()
