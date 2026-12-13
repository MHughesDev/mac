"""Test the built desktop. ORBIT_CAPTURES optionally saves screenshots locally."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import unittest

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent


class VisualTests(unittest.TestCase):
    def test_keyboard_dock(self):
        with TemporaryDirectory() as tmp, sync_playwright() as pw:
            shutil.copy(ROOT / "profiles.js", tmp)
            subprocess.run([sys.executable, ROOT / "orbit/build.py"], cwd=tmp, check=True)
            handler = partial(SimpleHTTPRequestHandler, directory=Path(tmp) / "dist")
            with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
                Thread(target=server.serve_forever, daemon=True).start()
                try:
                    browser = pw.chromium.launch(
                        executable_path=shutil.which("chromium") or shutil.which("google-chrome"))
                    url = f"http://127.0.0.1:{server.server_port}/"
                    for width, height, scale in ((1280, 720, 1), (640, 360, 2), (320, 568, 1)):
                        for mode in ("light", "dark", "more", "forced"):
                            with self.subTest(width=width, mode=mode):
                                page = browser.new_page(
                                    viewport=dict(width=width, height=height), device_scale_factor=scale,
                                    color_scheme="dark" if mode == "dark" else "light",
                                    reduced_motion="reduce",
                                    contrast="more" if mode == "more" else "no-preference",
                                    forced_colors="active" if mode == "forced" else "none")
                                page.goto(url)
                                # The header remains inert until the asynchronous workspace load completes.
                                page.wait_for_selector('body[data-storage="saved"]')
                                self.check_dock(page, width, mode)
                                page.close()
                    browser.close()
                finally:
                    server.shutdown()

    def check_dock(self, page, width, mode):
        self.assertTrue(page.evaluate("""document.documentElement.scrollWidth <= innerWidth &&
            document.documentElement.scrollHeight <= innerHeight"""))
        if folder := os.getenv("ORBIT_CAPTURES"):
            page.screenshot(path=Path(folder) / f"desktop-{width}-{mode}.png")
        page.locator("#info").focus()
        buttons = page.locator(".dock button")
        self.assertGreaterEqual(buttons.count(), 5)
        for button in buttons.all():
            page.keyboard.press("Tab")
            self.assertTrue(button.evaluate("""button => {
                const rect = button.getBoundingClientRect()
                const style = getComputedStyle(button)
                return button.matches(':focus-visible') && parseFloat(style.outlineWidth) >= 3 &&
                    style.transitionDuration === '0s' && rect.width >= 44 && rect.height >= 44 &&
                    rect.top >= 0 && rect.bottom <= innerHeight && rect.left >= 0 && rect.right <= innerWidth &&
                    button.contains(document.elementFromPoint(rect.x + 20, rect.y + 20))
            }"""), button.get_attribute("title"))
        page.get_by_role("button", name="Tasks", exact=True).click()
        self.assertTrue(page.locator(".panel").evaluate("""panel =>
            panel.getBoundingClientRect().bottom <= document.querySelector('.dock').getBoundingClientRect().top"""))
        if folder:
            page.screenshot(path=Path(folder) / f"desktop-{width}-{mode}-task.png")
        if mode == "light":
            page.get_by_label("New task").fill("Tea")
            page.get_by_role("button", name="Add", exact=True).click()
            checkbox = page.get_by_role("checkbox")
            self.assertLessEqual(checkbox.evaluate("el => el.offsetWidth"), 24)
            self.assertGreaterEqual(checkbox.evaluate("el => el.parentElement.offsetHeight"), 44)
            checkbox.check()
            self.assertTrue(checkbox.is_checked())
        if width <= 640 and mode in ("light", "more", "forced"):
            page.keyboard.press("Escape")
            self.check_editor(page, width, mode, folder)

    def check_editor(self, page, width, mode, folder):
        # Text enlargement and browser zoom exercise different constraints.
        percent = {"light": 100, "more": 125, "forced": 200}[mode]
        page.add_style_tag(content=f":root {{ font-size: {percent}% }}")
        self.assertTrue(page.evaluate("""document.documentElement.scrollWidth <= innerWidth &&
            document.querySelector("#environment").offsetWidth >= 44"""))
        notes = page.locator('.dock [title="Notes"]')
        for dismiss in ("Escape", "Close"):
            notes.press("Enter")
            self.assertTrue(page.locator("textarea").evaluate("""area => {
                const rect = area.getBoundingClientRect()
                const viewport = area.closest('.tool-content').getBoundingClientRect()
                return area.matches(':focus-visible') && rect.top >= viewport.top + 6 &&
                    rect.bottom <= viewport.bottom - 6
            }"""))
            if dismiss == "Escape":
                if folder:
                    page.screenshot(path=Path(folder) / f"desktop-{width}-{mode}-notes-{percent}.png")
                page.keyboard.press("Escape")
            else:
                page.locator(".window-title .close").press("Enter")
            self.assertTrue(notes.evaluate("el => el === document.activeElement"))
            page.keyboard.press("Tab")
            self.assertEqual(page.evaluate("document.activeElement.title"), "Timer")
