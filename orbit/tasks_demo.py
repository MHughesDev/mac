"""Operator-only demonstration of the Tasks tool. Never loaded by a site."""

import asyncio
import shutil
import subprocess
import sys
import uuid
from contextlib import asynccontextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

from playwright.async_api import Error, async_playwright

from .control import Control

ROOT = Path(__file__).resolve().parents[1]
URL = "https://orbit.invalid/"
TIMEOUT = 3

# One browser turn checks the exact workspace and submits the built-in form.
# No external input is interpreted as code, a URL, a selector or a key sequence.
_ADD = """([panelId, text]) => {
    const panel = document.getElementById(panelId);
    const input = panel?.querySelector('input[aria-label="New task"]');
    const rows = panel?.querySelector('.task-list');
    if (location.href !== 'https://orbit.invalid/' ||
        document.body.dataset.storage !== 'saved' ||
        document.querySelector('dialog[open]') ||
        !panel?.matches('.window[data-tool="Tasks"][data-front="true"]') ||
        !input?.form || !input.getClientRects().length ||
        input.value || input.disabled || !rows ||
        rows.querySelector('input[aria-label="Edit task"]')) return false;
    const count = rows.childElementCount;
    input.value = text;
    input.form.requestSubmit();
    return rows.childElementCount === count + 1 &&
        rows.lastElementChild.querySelector('label')?.textContent === text.trim();
}"""


class _Task:
    capabilities = frozenset({"input"})

    def __init__(self, page, panel):
        self.page = page
        self.panel = panel
        self.submit = None

    def input(self, payload):
        text = payload.get("add")
        if (
            set(payload) != {"add"}
            or type(text) is not str
            or not text.strip()
            or not text.isprintable()
            or len(text.encode("utf-16-le")) > 280
        ):
            raise ValueError("Invalid task")
        # Only a synchronous authorization handoff runs under the broker lock.
        self.submit(text)

    def stop(self):
        self.submit = None

    async def apply(self, text):
        if not await self.page.evaluate(_ADD, [self.panel, text]):
            return False
        await self.page.wait_for_selector('body[data-storage="saved"]')
        return True


class Demo:
    """One trusted owner serializes all operations. No background dispatcher."""

    def __init__(self, host, tasks):
        self.host = host
        self.tasks = tasks
        self.sessions = {key: host.register(task) for key, task in tasks.items()}
        self.clients = {key: host.connect() for key in tasks}
        self.serial = asyncio.Lock()

    async def command(self, line):
        async with self.serial:
            words = line.split(maxsplit=2)
            if words in (["pause"], ["resume"]):
                if words[0] == "pause":
                    self.host.pause()
                else:
                    self.host.resume()
                return "ok"
            if len(words) < 2 or words[1] not in self.tasks:
                return "invalid"
            op, key = words[:2]
            sid, client = self.sessions[key], self.clients[key]
            if len(words) == 3:
                if op == "grant":
                    try:
                        ttl = int(words[2])
                        if not 1 <= ttl <= 300:
                            return "invalid"
                        self.host.grant(client, sid, scope={"input"}, ttl=ttl)
                    except ValueError:
                        return "denied"
                    return "ok"
                if op == "queue":
                    reply = client.request(
                        {
                            "id": uuid.uuid4().hex,
                            "session": sid,
                            "v": 1,
                            "op": "input",
                            "payload": {"add": words[2]},
                        }
                    )
                    return reply.get("result", reply.get("error"))
                return "invalid"
            if op == "dispatch":
                return await self._dispatch(sid, self.tasks[key])
            actions = {
                "revoke": self.host.revoke,
                "takeover": self.host.takeover,
                "release": self.host.release,
                "stop": self.host.stop,
            }
            if op not in actions:
                return "invalid"
            actions[op](sid)
            return "ok"

    async def _dispatch(self, sid, task):
        # One command-local value, never retained between calls. No I/O under
        # Control's lock and no opportunity to accept another operator action
        # until the single UI turn finishes or the context is destroyed.
        text = None

        def accept(value):
            nonlocal text
            text = value

        task.submit = accept
        try:
            if not self.host.dispatch(sid):
                return "rejected"
        finally:
            task.submit = None
        try:
            if await asyncio.wait_for(task.apply(text), TIMEOUT):
                return "saved"
        except (TimeoutError, Error):
            self.host.stop(sid)
            # Ambiguous result. Never continue if teardown cannot be confirmed.
            await asyncio.wait_for(task.page.context.close(), TIMEOUT)
            return "stopped"
        self.host.revoke(sid)
        return "revoked"


@asynccontextmanager
async def launch(*, headless=False, clock=None):
    with TemporaryDirectory() as folder:
        root = Path(folder)
        shutil.copyfile(ROOT / "profiles.js", root / "profiles.js")
        await asyncio.to_thread(
            subprocess.run,
            [sys.executable, ROOT / "orbit/build.py"],
            cwd=root,
            check=True,
            timeout=10,
        )
        assets = {
            URL + ("" if p.name == "index.html" else p.name): p
            for p in (root / "dist").iterdir()
        }

        async def route(request):
            path = assets.get(request.request.url)
            if path is None:
                await request.abort()
            else:
                await request.fulfill(
                    path=path,
                    headers={
                        "Content-Security-Policy": "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; "
                        "img-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"
                    },
                )

        async with async_playwright() as pw:
            browser = await pw.chromium.launch(
                headless=headless,
                executable_path=(
                    shutil.which("chromium") or shutil.which("google-chrome")
                ),
            )
            try:
                tasks = {}
                for key in ("a", "b"):
                    context = await browser.new_context(
                        service_workers="block", accept_downloads=False
                    )
                    await context.route("**/*", route)
                    page = await context.new_page()
                    page.set_default_timeout(5000)
                    await page.goto(URL)
                    await page.get_by_role("button", name="Tasks", exact=True).click()
                    await page.wait_for_selector('body[data-storage="saved"]')
                    panel = await page.locator(
                        '.window[data-tool="Tasks"]'
                    ).get_attribute("id")
                    await page.evaluate(
                        "key=>document.title='Orbit demo '+key", key.upper()
                    )
                    tasks[key] = _Task(page, panel)
                demo = Demo(Control() if clock is None else Control(clock), tasks)
                try:
                    yield demo
                finally:
                    demo.host.pause()
                    for client in demo.clients.values():
                        client.close()
            finally:
                await browser.close()


async def main():
    if not sys.stdin.isatty():
        raise SystemExit("An interactive operator terminal is required.")
    async with launch() as demo:
        print(
            "Temporary workspaces a and b. Input is off until granted. No changes survive exit."
        )
        print("grant a 30 | queue a Buy tea | dispatch a | takeover a | release a")
        print("revoke a | stop a | pause | resume | quit")
        while True:
            try:
                line = await asyncio.to_thread(input, "operator> ")
            except EOFError:
                break
            if line.strip() == "quit":
                break
            print(await demo.command(line))


if __name__ == "__main__":
    asyncio.run(main())
