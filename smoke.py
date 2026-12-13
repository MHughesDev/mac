"""Run with Playwright for Python and Chromium."""
import shutil
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
from threading import Thread
from playwright.sync_api import sync_playwright

with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=shutil.which("chromium"))
    page = browser.new_page()
    page.set_default_timeout(3000)
    errors = []
    page.on("pageerror", lambda err: errors.append(str(err)))
    server = ThreadingHTTPServer(("127.0.0.1", 0), SimpleHTTPRequestHandler)
    Thread(target=server.serve_forever, daemon=True).start()
    page.goto(f"http://127.0.0.1:{server.server_port}/")
    page.screenshot(path="preview.png", full_page=True)
    def click(label):
        page.get_by_role("button", name=label, exact=True).click()
    click("Notes")
    page.fill("textarea", "original")
    click("Close")
    for profile in ['desktop-15-r1', 'desktop-26-r1']:
        click("＋ New environment")
        page.select_option("#profile", profile)
        page.fill("#target", "99")
        click("Create")
        assert page.is_visible("dialog")
        page.fill("#target", profile.split("-")[1] + ".1")
        click("Create")
        page.fill("#min", "26.2")
        assert "Below" in page.inner_text("#check")
        click("Notes")
        assert not page.input_value("textarea")
        click("Close")
        click("Settings")
        click("Night wallpaper")
        click("Close")
    page.select_option("#environment", "0")
    page.reload()
    click("Notes")
    assert page.input_value("textarea") == "original"
    assert not errors, errors
    browser.close()
    server.shutdown()
