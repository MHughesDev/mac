# Local control core v1

The core is off by default. The separate [Tasks demonstration](#optional-tasks-demonstration) is explicitly launched. The core alone opens no browser or network listener. The operator must explicitly select a trusted adapter and supply two private inherited binary pipes for each client. Never expose Python objects to an untrusted client. Importing this module creates no sessions.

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

## Optional Tasks demonstration

With Python 3.12, Playwright and Chromium installed as in [Testing](TESTING.md), run `python -m orbit.tasks_demo` from an interactive terminal at the repository root. This explicitly opens two temporary Chromium contexts named A and B, each running a fresh local build of Orbit Desktop. All workspace data disappears on exit. Use fictional task text because your terminal displays commands.

The terminal is the trusted human operator. Two in-process test clients use the broker request path, each with a different session and no initial grant. Only the operator can authorize inputs for 1–300 seconds. Each input can append one printable task of up to 140 UTF-16 units. The clients have no observation scope. Inspect the actual Tasks windows to verify the result. Try these commands one line at a time.

```text
queue a No consent yet
grant a 60
grant b 60
queue a Block this
queue b Buy tea
takeover a
dispatch a
dispatch b
release a
grant a 1
queue a Wait two seconds before dispatch
dispatch a
pause
resume
quit
```

The first request is denied. Takeover drops A's queued change and blocks new grants until release. B saves one task. To see expiry, pause for two seconds before the last dispatch. Use `revoke b` to discard a grant or `stop b` to end the session permanently. Resume, release and restart never restore a grant.

A single operator loop serializes commands. The broker checks consent when dispatch starts. It hands off one validated value synchronously without doing browser I/O under its lock. One fixed UI operation then checks the original Tasks window, foreground state and absence of drafts, submits the actual form and waits for a saved state. A changed UI revokes access. An ambiguous timeout after three seconds stops that session and discards the temporary context. Failed teardown ends the demo. Nothing retries. An accepted dispatch may finish before a pause or takeover is acknowledged. Acknowledgment waits for that operation to settle. It cannot undo a saved task.

The bundled shell contains no demo channel or grants. The launcher handles local static requests for a synthetic address in memory and rejects other requests. No server, external client connection, real browser profile, arbitrary evaluator or debug port is exposed. The parent owns the browser. This is a trusted demonstration, with no production agent attachment or resource admission.

Run `python -m unittest test_control test_tasks_demo` for protocol and tool evidence. The latter checks rendered tasks after reload, independence, draft preservation, expiry, pause, takeover ordering and timeout handling. For rollback, quit the demo. No production configuration changes.
