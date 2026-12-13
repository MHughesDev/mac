"""Exercise real IndexedDB transactions and controlled failure paths in Chromium."""

import json
import shutil
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

from playwright.sync_api import sync_playwright

KEY = "orbit/desktop/1"
LEGACY = {
    "index": 1,
    "items": [
        {
            "name": "Desk",
            "note": "",
            "profile": "desktop-26-r1",
            "target": "26.0",
            "night": False,
            "alt": False,
        },
        {
            "name": "Older",
            "note": "<em>Olá</em>",
            "profile": "desktop-15-r1",
            "target": "15.1",
            "night": True,
            "alt": True,
            "duration": 33,
            "start": 100,
            "tasks": [{"text": "Tea", "done": True}],
        },
    ],
}
RAW = json.dumps(LEGACY)
READ = """async () => {
  const db = await new Promise(resolve => {
    const request = indexedDB.open("orbit/desktop/2");
    request.onsuccess = () => resolve(request.result);
  });
  const tables = Array.from(db.objectStoreNames);
  const result = {};
  await Promise.all(tables.map(name => new Promise(resolve => {
    const r = db.transaction(name).objectStore(name).getAll();
    r.onsuccess = () => {result[name] = r.result;resolve()};
  })));
  db.close();
  return result;
}"""


def recovery(page):
    with page.expect_download() as event:
        page.locator("#backup").click()
    return event.value.path().read_text()


def wait(page, expected="saved"):
    page.wait_for_selector(f'body[data-storage="{expected}"]')


def simultaneous_edits(browser, url, *, broadcast):
    context = browser.new_context()
    context.set_default_timeout(5000)
    if not broadcast:
        context.add_init_script("window.BroadcastChannel = undefined")
    try:
        first = context.new_page()
        first.goto(url)
        first.get_by_role("button", name="Notes").click()
        wait(first)
        with first.expect_popup() as popup:
            first.evaluate("() => { window.peer = window.open(location.href); }")
        second = popup.value
        wait(second)
        before = first.evaluate(READ)
        assert before == second.evaluate(READ)

        # Start both writes in one browser turn, before either editor can process
        # a commit or a broadcast. Never rely on which transaction wins.
        drafts = ["Left draft 🫖", "Right draft 🍵"]
        first.evaluate(
            """texts => {
          [window, window.peer].forEach((tab, index) => {
            const field = tab.document.querySelector('textarea');
            field.value = texts[index];
            field.dispatchEvent(new tab.Event('input', {bubbles: true}));
          });
        }""",
            drafts,
        )
        pages = [first, second]
        for tab in pages:
            tab.wait_for_function("document.body.dataset.storage !== 'saving'")
        states = [tab.get_attribute("body", "data-storage") for tab in pages]
        assert sorted(states) == ["error", "saved"]
        loser = states.index("error")
        stale = pages[loser]
        stale.locator("#retry").click()
        wait(stale, "error")
        copy = json.loads(recovery(stale))
        assert copy["workspaces"][copy["activeId"]]["notes"][0]["text"] == drafts[loser]

        winner = pages[1 - loser]
        after = winner.evaluate(READ)
        assert after["metadata"][0]["revision"] == before["metadata"][0]["revision"] + 1
        winner.reload()
        wait(winner)
        assert winner.input_value("textarea") == drafts[1 - loser]
    finally:
        context.close()


def exercise(browser, url):
    def seeded(raw=RAW, setup=""):
        page = browser.new_context().new_page()
        page.set_default_timeout(5000)
        page.goto(url + "profiles.js")
        page.evaluate("(raw) => localStorage.setItem('orbit/desktop/1', raw)", raw)
        if setup:
            page.add_init_script(setup)
        page.goto(url)
        return page

    page = seeded()
    wait(page)
    before = page.evaluate(READ)
    meta = before["metadata"][0]
    assert meta["activeId"] == meta["order"][1] and not meta["pending"]
    assert all(len(rows) == 2 for key, rows in before.items() if key != "metadata")
    selected = next(w for w in before["workspaces"] if w["id"] == meta["activeId"])
    assert selected["duration"] == 33 and selected["start"] == 100
    assert selected["tasks"][0]["done"] and selected["tasks"][0]["id"]
    assert page.locator("#device").evaluate("d=>d.classList.contains('night')")
    page.reload()
    wait(page)
    assert before == page.evaluate(READ)
    assert page.evaluate("key=>localStorage.getItem(key)", KEY) == RAW
    page.get_by_role("button", name="Notes").click()
    assert page.input_value("textarea") == "<em>Olá</em>"

    wait(page)
    after_open = page.evaluate(READ)["metadata"][0]["revision"]
    assert after_open == 2  # Layout change after migration.

    # Two tabs hold the same revision. B cannot overwrite A, even without delivery of a broadcast.
    other = page.context.new_page()
    other.add_init_script("window.BroadcastChannel = undefined")
    other.goto(url)
    wait(other)
    other.get_by_role("button", name="Notes").click()
    page.fill("textarea", "first draft")
    wait(page)
    other.fill("textarea", "second draft")
    wait(other, "error")
    draft = json.loads(recovery(other))
    assert draft["workspaces"][meta["activeId"]]["notes"][0]["text"] == "second draft"
    saved = page.evaluate(READ)
    assert saved["metadata"][0]["revision"] == after_open + 1
    assert (
        next(n for n in saved["documents"] if n["id"] == selected["activeNoteId"])[
            "text"
        ]
        == "first draft"
    )
    assert [
        n["revision"]
        for n in saved["documents"]
        if n["workspaceId"] != meta["activeId"]
    ] == [1]

    # Force an error after metadata.put has already been enqueued. The entire write must roll back.
    page.evaluate("""() => {
        const original = IDBObjectStore.prototype.put;
        IDBObjectStore.prototype.put = function(...args) {
          if (this.name === 'documents') {
            IDBObjectStore.prototype.put = original;
            throw new DOMException('Storage full', 'QuotaExceededError');
          }
          return original.apply(this, args);
        };
    }""")
    page.fill("textarea", "retry draft")
    wait(page, "error")
    assert (
        page.evaluate(READ) == saved and page.input_value("textarea") == "retry draft"
    )
    page.locator("#retry").click()
    wait(page)
    page.reload()
    wait(page)
    page.get_by_role("button", name="Notes").click()
    assert page.input_value("textarea") == "retry draft"
    page.context.close()

    for raw in ("{", RAW.replace("desktop-15-r1", "missing-profile")):
        page = seeded(raw)
        wait(page, "error")
        assert recovery(page) == raw
        if raw != "{":
            assert "missing-profile" in page.inner_text("#save-status")
        assert all(not rows for rows in page.evaluate(READ).values())
        page.context.close()

    page = seeded(
        setup="Object.defineProperty(window, 'indexedDB', {value: undefined});"
    )
    wait(page, "error")
    assert recovery(page) == RAW
    page.context.close()

    for fail_at in (1, 2):
        page = seeded(
            setup=f"""
          let count = 0;
          const original = IDBObjectStore.prototype.put;
          IDBObjectStore.prototype.put = function(...args) {{
            if (this.name === 'metadata' && ++count === {fail_at})
              throw new DOMException('Quota exceeded', 'QuotaExceededError');
            return original.apply(this, args);
          }};
        """
        )
        wait(page, "error")
        assert recovery(page) == RAW
        rows = page.evaluate(READ)
        if fail_at == 1:
            assert all(not table for table in rows.values())
        else:
            assert rows["metadata"][0]["pending"]
        retry = page.context.new_page()
        retry.goto(url)
        wait(retry)
        assert retry.evaluate("key=>localStorage.getItem(key)", KEY) == RAW
        restored = retry.evaluate(READ)
        assert not restored["metadata"][0]["pending"]
        if fail_at == 2:
            assert rows["documents"] == restored["documents"]
        page.context.close()


if __name__ == "__main__":
    with (
        sync_playwright() as pw,
        ThreadingHTTPServer(
            ("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory="dist")
        ) as server,
    ):
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(
            executable_path=shutil.which("chromium") or shutil.which("google-chrome")
        )
        try:
            url = f"http://127.0.0.1:{server.server_port}/"
            exercise(browser, url)
            for broadcast in (True, False):
                simultaneous_edits(browser, url, broadcast=broadcast)
        finally:
            browser.close()
            server.shutdown()
