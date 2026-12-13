"""Exercise persisted window arrangements in the packaged desktop client."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import shutil
from threading import Thread

from playwright.sync_api import expect, sync_playwright


with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=shutil.which("chromium") or shutil.which("google-chrome"))
    page = browser.new_page(viewport={"width": 1280, "height": 720})
    page.set_default_timeout(3500)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    server = ThreadingHTTPServer(("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory="dist"))
    Thread(target=server.serve_forever, daemon=True).start()
    page.goto(f"http://127.0.0.1:{server.server_port}/")

    notes = page.locator('.window[data-tool="Notes"]')
    tasks = page.locator('.window[data-tool="Tasks"]')
    launcher = page.locator('.dock [title="Notes"]')
    launcher.press("Enter")
    page.keyboard.press("Escape")
    expect(launcher).to_be_focused()
    launcher.press("Enter")
    notes.locator(".close").press("Enter")
    expect(launcher).to_be_focused()
    page.keyboard.press("Tab")
    expect(page.locator('.dock [title="Timer"]')).to_be_focused()

    launcher.click()
    note_id = notes.get_attribute("id")
    area = notes.locator("textarea")
    area.fill("A careful draft")
    area.evaluate("el => el.setSelectionRange(2, 9)")
    page.locator('.dock [title="Tasks"]').click()
    tasks.get_by_label("New task").fill("unfinished")
    assert notes.bounding_box()["x"] + notes.bounding_box()["width"] < tasks.bounding_box()["x"]
    original = notes.bounding_box()
    move = notes.locator(".move")
    move.press("ArrowLeft")
    move.press("Shift+ArrowRight")
    moved = notes.bounding_box()
    assert moved["x"] == original["x"] - 24 and moved["width"] == original["width"] + 24
    notes.locator('[title="Maximize"]').press("Enter")
    assert notes.bounding_box()["width"] > moved["width"]
    notes.locator('[title="Restore"]').press("Enter")
    assert notes.bounding_box() == moved
    notes.locator('[title="Minimize"]').click()
    expect(notes).to_be_hidden()
    expect(tasks.get_by_label("New task")).to_be_focused()
    launcher.click()
    expect(area).to_be_focused()
    assert area.evaluate("el=>el.value.slice(el.selectionStart,el.selectionEnd)") == "careful"

    page.click("#add")
    page.click("#create .primary")
    expect(notes).to_have_count(0)
    launcher.click()
    assert notes.get_attribute("id") != note_id
    expect(area).to_have_value("")
    page.select_option("#environment", "0")
    expect(area).to_have_value("A careful draft")
    expect(tasks.get_by_label("New task")).to_have_value("unfinished")
    expect(notes).to_have_attribute("id", note_id)
    expect(notes).to_have_attribute("data-front", "true")
    assert notes.bounding_box() == moved
    page.set_viewport_size({"width": 360, "height": 760})
    expect(tasks).to_be_hidden()
    expect(notes).to_be_visible()
    assert notes.bounding_box()["x"] + notes.bounding_box()["width"] <= 360
    page.set_viewport_size({"width": 1280, "height": 720})
    expect(tasks).to_be_visible()
    assert notes.bounding_box() == moved
    notes.locator('[title="Minimize"]').click()
    page.wait_for_selector("body[data-storage=saved]")
    page.reload()
    expect(tasks).to_be_visible()
    expect(notes).to_be_hidden()
    launcher.click()
    assert notes.bounding_box() == moved
    page.keyboard.press("Escape")
    expect(notes).to_have_count(0)
    expect(tasks).to_have_attribute("data-front", "true")
    assert not errors, errors
    browser.close()
    server.shutdown()
