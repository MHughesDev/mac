"""Opt-in control core for trusted, synchronous, in-memory adapters."""
import json
import re
import threading
import time
import uuid
from collections import deque
from dataclasses import dataclass, field

FRAME = 16384
PENDING = 32
REQUESTS = 1024
_IDENTIFIER = re.compile(r"[A-Za-z0-9_-]{1,64}")
_OPERATIONS = ("observe", "input", "describe", "list")


def _encode(value):
    data = json.dumps(value, allow_nan=False, separators=(",", ":")).encode()
    if len(data) >= FRAME:
        raise ValueError("oversized frame")
    return data


def _unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate key")
    return result


@dataclass
class _Session:
    adapter: object
    owner: object = None
    expires: float = 0
    scope: frozenset = frozenset()
    generation: int = 0
    human: bool = False
    stopped: bool = False
    queue: deque = field(default_factory=deque)

    def invalidate(self):
        self.generation += 1
        self.owner = None
        self.scope = frozenset()
        self.queue.clear()


class Control:
    """Only the trusted host calls this API. Clients communicate over pipes."""

    def __init__(self, clock=time.monotonic):
        self._clock = clock
        self._lock = threading.Lock()
        self._sessions = {}
        self._paused = False
        self.events = deque(maxlen=256)

    def register(self, adapter):
        with self._lock:
            sid = uuid.uuid4().hex
            self._sessions[sid] = _Session(adapter)
            return sid

    def connect(self):
        return Connection(self)

    def grant(self, conn, sid, *, scope, ttl=60):
        scope = frozenset(scope)
        with self._lock:
            s = self._sessions[sid]
            if (conn._host is not self or conn._closed or self._paused or s.human or s.stopped
                    or not scope or not scope <= {"observe", "input"}
                    or not scope <= s.adapter.capabilities
                    or type(ttl) not in (int, float) or not 0 < ttl <= 86400):
                raise ValueError("grant refused")
            s.invalidate()
            s.owner = conn
            s.expires = self._clock() + ttl
            s.scope = scope
            self.events.append(("grant", sid, "ok"))

    def revoke(self, sid):
        with self._lock:
            self._sessions[sid].invalidate()
            self.events.append(("revoke", sid, "ok"))

    def takeover(self, sid):
        with self._lock:
            s = self._sessions[sid]
            s.human = True
            s.invalidate()
            self.events.append(("takeover", sid, "ok"))

    def release(self, sid):
        with self._lock:
            self._sessions[sid].human = False
            self.events.append(("release", sid, "ok"))

    def pause(self):
        with self._lock:
            self._paused = True
            for s in self._sessions.values():
                s.invalidate()
            self.events.append(("pause", None, "ok"))

    def resume(self):
        with self._lock:
            self._paused = False
            self.events.append(("resume", None, "ok"))

    def stop(self, sid):
        with self._lock:
            s = self._sessions[sid]
            if s.stopped:
                return
            s.invalidate()
            s.stopped = True
            try:
                s.adapter.stop()
            except Exception:
                self.events.append(("stop", sid, "adapter_failed"))
                raise RuntimeError("stop failed") from None
            self.events.append(("stop", sid, "ok"))

    def _active(self, sid, conn):
        s = self._sessions.get(sid)
        if s is None or conn is None or s.owner is not conn:
            return False
        if not self._clock() < s.expires:
            s.invalidate()
            self.events.append(("expire", sid, "ok"))
            return False
        return True

    def dispatch(self, sid):
        """Apply at most one input, ordered with consent changes under the lock."""
        with self._lock:
            s = self._sessions[sid]
            if not self._active(sid, s.owner) or not s.queue:
                return False
            generation, payload = s.queue.popleft()
            if (generation != s.generation or "input" not in s.scope
                    or "input" not in s.adapter.capabilities):
                return False
            try:
                s.adapter.input(payload)
            except Exception:
                s.invalidate()
                self.events.append(("dispatch", sid, "adapter_failed"))
                return False
            self.events.append(("dispatch", sid, "ok"))
            return True

    def _apply(self, conn, sid, op, payload):
        if op not in _OPERATIONS:
            return {"error": "unsupported"}
        if op != "input" and payload:
            return {"error": "invalid"}
        if op == "list":
            if sid:
                return {"error": "invalid"}
            return {"result": sorted(k for k in self._sessions if self._active(k, conn))}
        if not self._active(sid, conn):
            return {"error": "denied"}
        s = self._sessions[sid]
        caps = s.adapter.capabilities & {"observe", "input"}
        if op == "describe":
            return {"result": {"capabilities": sorted(caps), "scope": sorted(s.scope & caps)}}
        if op not in caps:
            return {"error": "unsupported"}
        if op not in s.scope:
            return {"error": "denied"}
        if op == "input":
            if len(s.queue) >= PENDING:
                return {"error": "queue_full"}
            s.queue.append((s.generation, payload))
            return {"result": "queued"}
        snapshot = s.adapter.observe()
        if not isinstance(snapshot, dict):
            raise ValueError("invalid observation")
        return {"result": snapshot}


class Connection:
    def __init__(self, host):
        self._host = host
        self._closed = False
        self._seen = set()

    def close(self):
        with self._host._lock:
            self._closed = True
            for sid, s in self._host._sessions.items():
                if s.owner is self:
                    s.invalidate()
                    self._host.events.append(("disconnect", sid, "ok"))

    def request(self, message):
        try:
            msg = json.loads(_encode(message))
            if not isinstance(msg, dict) or set(msg) != {"id", "v", "session", "op", "payload"}:
                raise ValueError()
            ident, sid, op = msg["id"], msg["session"], msg["op"]
            if (type(msg["v"]) is not int or msg["v"] != 1
                    or not isinstance(ident, str) or not _IDENTIFIER.fullmatch(ident)
                    or not isinstance(sid, str) or not isinstance(op, str)
                    or not isinstance(msg["payload"], dict)):
                raise ValueError()
        except (ValueError, TypeError, RecursionError):
            return {"id": None, "error": "invalid"}
        host = self._host
        with host._lock:
            if self._closed:
                return {"id": ident, "error": "denied"}
            if ident in self._seen:
                return {"id": ident, "error": "duplicate"}
            if len(self._seen) >= REQUESTS:
                return {"id": ident, "error": "request_limit"}
            self._seen.add(ident)
            try:
                answer = host._apply(self, sid, op, msg["payload"])
                reply = json.loads(_encode({"id": ident, **answer}))
            except Exception:
                if sid in host._sessions and host._sessions[sid].owner is self:
                    host._sessions[sid].invalidate()
                reply = {"id": ident, "error": "adapter_failed"}
            host.events.append((op if op in _OPERATIONS else "unknown",
                                sid if sid in host._sessions else None, reply.get("error", "ok")))
            return reply

    def serve(self, reader, writer):
        """Read one bounded UTF-8 JSON object per line on inherited binary pipes."""
        try:
            while line := reader.readline(FRAME + 1):
                incomplete = len(line) > FRAME or not line.endswith(b"\n")
                try:
                    if incomplete:
                        raise ValueError()
                    reply = self.request(json.loads(line.decode("utf8"), object_pairs_hook=_unique))
                except (ValueError, RecursionError):
                    reply = {"id": None, "error": "invalid"}
                writer.write(_encode(reply) + b"\n")
                writer.flush()
                if incomplete:
                    break
        finally:
            self.close()
