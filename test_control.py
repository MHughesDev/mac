import io
import json
import unittest
from unittest.mock import Mock

from orbit.control import Control, FRAME, PENDING, REQUESTS


class Tool:
    """In-memory workspace fixture. Input selects an existing built-in tool."""
    capabilities = frozenset({"observe", "input"})

    def __init__(self):
        self.active = None
        self.stopped = False

    def observe(self):
        return {"active": self.active}

    def input(self, payload):
        if payload not in ({"open": "Notes"}, {"open": "Tasks"}):
            raise ValueError("private details")
        self.active = payload["open"]

    def stop(self):
        self.stopped = True


def message(sid, op="input", ident="1"):
    return {"v": 1, "id": ident, "session": sid, "op": op,
            "payload": {"open": "Notes"} if op == "input" else {}}


class Consent(unittest.TestCase):
    def setUp(self):
        self.now = 0
        self.host = Control(clock=lambda: self.now)
        self.a, self.b = Tool(), Tool()
        self.x, self.y = map(self.host.register, [self.a, self.b])
        self.left, self.right = self.host.connect(), self.host.connect()

    def grant(self):
        self.host.grant(self.left, self.x, scope={"observe", "input"}, ttl=5)
        self.host.grant(self.right, self.y, scope={"input"}, ttl=10)

    def queue(self):
        self.grant()
        for conn, sid in [(self.left, self.x), (self.right, self.y)]:
            self.assertEqual(conn.request(message(sid)), {"id": "1", "result": "queued"})

    def isolated(self):
        self.assertFalse(self.host.dispatch(self.x))
        self.assertTrue(self.host.dispatch(self.y))
        self.assertEqual((self.a.active, self.b.active), (None, "Notes"))

    def test_granted_list_only(self):
        self.assertEqual(self.left.request(message("", "list"))["result"], [])
        self.grant()
        self.assertEqual(self.left.request(message("", "list", "2"))["result"], [self.x])
        self.assertEqual(self.left.request(message(self.y, "observe", "3"))["error"], "denied")
        self.assertEqual(self.right.request(message(self.y, "observe"))["error"], "denied")
        self.assertEqual(self.left.request(message(self.x, "describe", "4"))["result"],
                         {"capabilities": ["input", "observe"], "scope": ["input", "observe"]})

    def test_takeover(self):
        self.queue()
        self.host.takeover(self.x)
        self.host.revoke(self.x)
        self.host.pause()
        self.host.resume()
        with self.assertRaises(ValueError):
            self.grant()
        self.host.release(self.x)
        self.assertEqual(self.left.request(message(self.x, "input", "2"))["error"], "denied")
        self.grant()
        self.assertFalse(self.host.dispatch(self.x))
        self.assertFalse(self.host.dispatch(self.y))

    def test_revoke(self):
        self.queue()
        self.host.revoke(self.x)
        self.host.grant(self.left, self.x, scope={"input"})
        self.isolated()

    def test_expiry(self):
        self.queue()
        self.now = 5
        self.isolated()
        self.assertEqual(self.left.request(message("", "list", "2"))["result"], [])

    def test_disconnect(self):
        self.queue()
        self.left.close()
        self.isolated()
        with self.assertRaises(ValueError):
            self.grant()

    def test_stop(self):
        self.queue()
        self.host.stop(self.x)
        self.assertTrue(self.a.stopped)
        self.isolated()
        with self.assertRaises(ValueError):
            self.grant()

    def test_pause(self):
        self.queue()
        self.host.pause()
        with self.assertRaises(ValueError):
            self.grant()
        self.host.resume()
        for conn, sid in [(self.left, self.x), (self.right, self.y)]:
            self.assertFalse(self.host.dispatch(sid))
            self.assertEqual(conn.request(message(sid, "input", "2"))["error"], "denied")

    def test_queue_copy_and_replay(self):
        self.grant()
        msg = message(self.x)
        self.left.request(msg)
        self.assertEqual(self.left.request(msg)["error"], "duplicate")
        msg["payload"]["open"] = "Tasks"
        self.assertTrue(self.host.dispatch(self.x))
        self.assertFalse(self.host.dispatch(self.x))
        self.assertEqual(self.left.request(message(self.x, "observe", "2"))["result"], {"active": "Notes"})

    def test_limits(self):
        self.grant()
        for i in range(REQUESTS):
            reply = self.left.request(message(self.x, ident=str(i)))
            if i >= PENDING:
                self.assertEqual(reply["error"], "queue_full")
        self.assertEqual(self.left.request(message(self.x, ident="overflow"))["error"], "request_limit")
        self.assertEqual(self.left.request(message(self.x, ident="0"))["error"], "duplicate")

    def test_fail_closed(self):
        self.a.capabilities = frozenset({"observe"})
        self.a.observe = Mock(side_effect=RuntimeError("private details"))
        self.host.grant(self.left, self.x, scope={"observe"})
        self.assertEqual(self.left.request(message(self.x))["error"], "unsupported")
        self.assertEqual(self.left.request(message(self.x, "observe", "2"))["error"], "adapter_failed")
        self.assertEqual(self.left.request(message(self.x, "observe", "3"))["error"], "denied")
        self.assertNotIn("private", repr(self.host.events))

    def test_only_known_operations(self):
        self.grant()
        for op in ["grant", "pause", "takeover", "release", "stop", "private"]:
            self.assertEqual(self.left.request(message(self.x, op, op))["error"], "unsupported")
        msg = message(self.x)
        msg["payload"] = {"private": "contents"}
        self.left.request(msg)
        self.assertFalse(self.host.dispatch(self.x))
        self.assertNotIn("private", repr(self.host.events))
        self.assertNotIn("contents", repr(self.host.events))

    def test_pipe(self):
        self.grant()
        frame = json.dumps(message(self.x)).encode() + b"\n"
        output = io.BytesIO()
        self.left.serve(io.BytesIO(b'{"id":1,"id":2}\n' + frame + b'x' * FRAME + b'\n'), output)
        replies = list(map(json.loads, output.getvalue().splitlines()))
        self.assertEqual([r.get("error", r.get("result")) for r in replies], ["invalid", "queued", "invalid"])
        self.assertFalse(self.host.dispatch(self.x))

    def test_invalid(self):
        self.grant()
        for change in [{"v": True}, {"v": 2}, {"extra": 3}, {"id": []}, {"session": []},
                       {"payload": {"n": float("nan")}}, {"payload": {"text": "x" * FRAME}}]:
            self.assertEqual(self.left.request({**message(self.x), **change})["error"], "invalid")
        for ttl in [-1, 0, float("nan"), float("inf"), True]:
            with self.assertRaises(ValueError):
                self.host.grant(self.left, self.x, scope={"observe"}, ttl=ttl)

    def test_reassign(self):
        self.queue()
        self.host.grant(self.right, self.x, scope={"observe"})
        self.assertEqual(self.left.request(message(self.x, "observe", "2"))["error"], "denied")
        self.left.close()
        self.assertEqual(self.right.request(message(self.x, "observe", "2"))["result"], {"active": None})
        self.isolated()

    def test_failed_pipe_disconnect(self):
        self.queue()
        writer = Mock()
        writer.write.side_effect = BrokenPipeError()
        with self.assertRaises(BrokenPipeError):
            self.left.serve(io.BytesIO(b"{}\n"), writer)
        self.isolated()

    def test_invalid_snapshot_revokes(self):
        self.queue()
        self.a.observe = lambda: {"blob": "x" * FRAME}
        reply = self.left.request(message(self.x, "observe", "2"))
        self.assertEqual(reply, {"id": "2", "error": "adapter_failed"})
        self.isolated()
