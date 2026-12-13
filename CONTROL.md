# Local control core v1

The core is off by default. No browser connection, launcher, network listener or host controls are included. The operator must explicitly select a trusted adapter and supply two private inherited binary pipes for each client. Never expose Python objects to an untrusted client. Importing this module creates no sessions.

## Operator lifecycle

Run console or UI actions on the trusted side only. Example with the in-memory Notes and Tasks fixture from `test_control.py`:

```python
from orbit.control import Control
from test_control import Tool

host = Control()
sid = host.register(Tool())
client = host.connect()
host.grant(client, sid, scope={"input", "observe"}, ttl=60)
reply = client.request({"v": 1, "id": "a", "session": sid,
                        "op": "input", "payload": {"open": "Notes"}})
assert reply["result"] == "queued"
assert host.dispatch(sid)
host.takeover(sid)
host.release(sid)
client.close()
host.stop(sid)
```

For pipe use, run `client.serve(reader, writer)` in a dedicated thread instead of issuing local test requests. The host runs its own dispatch loop. EOF, broken pipes and explicit close revoke grants. Reader and writer ownership stays with the host. Allocate fresh sessions and require fresh grants after restart.

Each grant replaces any existing grant on that session. Expiration uses a monotonic deadline, checked on access and dispatch. Choose a positive TTL up to 86,400 seconds. Replacing a grant, revoking, pausing globally, stopping, taking over, disconnecting or expiring invalidates the queue generation and drops pending input. `host.resume()` after `host.pause()` and `host.release(sid)` after takeover both require a new grant. `host.revoke(sid)` never releases human control. Stop is terminal for the session.

Adapters must expose a frozen set of capabilities, a synchronous `stop()`, and only the declared methods. `observe()` returns a bounded, consented JSON object. `input(payload)` validates the exact operation and applies a single tool change. Adapters run inside the consent lock. Keep them short, nonblocking and non-reentrant. Never execute host commands or wait for external resources inside them. Takeover orders after an already executing command. It cannot undo effects. Failure revokes access and never retries input. Limit sessions and worker resources in the host before attaching adapters.

## Pipe messages

Send one UTF-8 JSON object per line, including a final LF, up to 16,384 bytes per frame including canonical re-encoding. Oversized or incomplete lines terminate the connection. Fields are exact. Use protocol integer `v` 1 and an `id` of 1–64 ASCII letters, digits, hyphens or underscores. IDs are single-use within a connection. After 1,024 requests reconnect and request fresh consent. Each session accepts up to 32 pending inputs.

```json
{"v":1,"id":"a","session":"","op":"list","payload":{}}
```

| Operation | Required session | Result |
| --- | --- | --- |
| list | Empty string | Only this connection's granted opaque session IDs |
| describe | Granted | Supported capabilities and effective scope |
| observe | Granted with observe | Adapter snapshot |
| input | Granted with input | `"queued"` pending host dispatch |

Only input accepts a nonempty payload. All operations require an object payload. A reply echoes `id` with either `result` or `error`. Malformed frames use a null ID. Errors include `invalid`, `denied`, `unsupported`, `duplicate`, `request_limit`, `queue_full` and `adapter_failed`. The last 256 in-memory events retain only event type, known session ID and outcome.

Run `python -m unittest test_control` to exercise two independent tool fixtures. This verifies the core only. Real host integration, resource admission and operator UI remain separate gates. To roll back, disconnect the clients and remove the host opt-in. No stored settings need migration.
