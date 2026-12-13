"""Exercise personal tools against a built Orbit shell in Chromium."""

import shutil
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread

from playwright.sync_api import sync_playwright

with sync_playwright() as pw:
    browser = pw.chromium.launch(
        executable_path=shutil.which("chromium") or shutil.which("google-chrome")
    )
    page = browser.new_page()
    page.set_default_timeout(3500)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    server = ThreadingHTTPServer(
        ("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory="dist")
    )
    Thread(target=server.serve_forever, daemon=True).start()
    page.goto(f"http://127.0.0.1:{server.server_port}/")

    def click(label):
        page.get_by_role("button", name=label, exact=True).click()

    def field(label):
        return page.get_by_label(label, exact=True)

    def reload():
        page.wait_for_selector('body[data-storage="saved"]')
        page.reload()

    title = "Té 🫖 <b>長い</b>"
    body = "<img src=x>\nΚαλημέρα 🌿"
    click("Notes")
    field("Note title").fill(title)
    field("Note").fill(body)
    click("New note")
    field("Note").fill("Second")
    click("Close")
    click("Notes")
    assert field("Note").input_value() == "Second"
    field("Search notes").fill("καλη")
    assert field("Notes list").locator('option:not([value=""])').count() == 1
    field("Notes list").select_option(label=title)
    assert field("Note").input_value() == body
    assert not page.locator(".panel img, .panel b").count()
    with page.expect_download() as downloading:
        click("Save a copy")
    assert downloading.value.path().read_text(encoding="utf-8") == title + "\n\n" + body
    reload()
    click("Notes")
    assert field("Note title").input_value() == title
    assert field("Note").input_value() == body
    click("Delete note")
    assert field("Note").input_value() == "Second"
    click("Undo delete")
    assert field("Note").input_value() == body
    click("Close")
    click("Tasks")
    field("New task").fill(title)
    click("Add")
    click("Edit")
    field("Edit task").fill(title + "!")
    field("New task").fill("Pending")
    click("Close")
    click("Timer")
    click("Start")
    click("Pause")
    click("Reset")
    click("Close")
    reload()
    click("Tasks")
    assert field("New task").input_value() == "Pending"
    assert field("Edit task").input_value() == title + "!"
    click("Save")
    click("Add")
    field(title + "!").check()
    click("Clear completed")
    assert page.get_by_role("checkbox").count() == 1
    click("Close")
    click("Tasks")
    click("Undo clear")
    assert field(title + "!").is_checked()
    assert page.get_by_role("checkbox").count() == 2
    assert not page.locator(".panel b").count()
    page.set_viewport_size({"width": 360, "height": 760})
    assert page.locator(".panel").evaluate("p=>p.scrollWidth<=p.clientWidth")
    reload()
    click("Tasks")
    assert field(title + "!").is_checked()
    assert not errors, errors
    browser.close()
    server.shutdown()
