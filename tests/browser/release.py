"""Release gates. Run at the repository root after the desktop build."""
import shutil
import tempfile
import unittest
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.sync_api import expect, sync_playwright


DIST = Path("dist")
# Future shared layers become required as their source files land.
LAYERS = {"tokens.css", "storage.js", "tools.js", "tools.css", "windows.js", "windows.css"}


def audit(root):
    expected = {"index.html", "app.js", "profiles.js", "style.css"}
    expected.update(name for name in LAYERS if (Path("orbit") / name).is_file())
    expected.update(name for name in ("client.js", "client.css") if Path(name).is_file())
    expected.add("LICENSE")
    if Path("NOTICE").is_file():
        expected.add("NOTICE")
    if root.is_symlink() or not root.is_dir():
        raise AssertionError("Expected a real distribution directory")
    actual = set()
    for path in root.iterdir():
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise AssertionError("Static output must consist of nonempty regular files")
        actual.add(path.name)
    if actual != expected:
        raise AssertionError(f"Unexpected output count: {len(actual - expected)}. Missing: {expected - actual}")
    for name in expected.intersection({"LICENSE", "NOTICE"}):
        if (root / name).read_bytes() != Path(name).read_bytes():
            raise AssertionError(f"Changed {name}")


def check_dock(page):
    for label in ("Tasks", "Notes", "Timer", "Settings", "About"):
        control = page.get_by_role("button", name=label, exact=True)
        if control.count() != 1 or not control.is_visible():
            raise AssertionError(f"Missing or duplicate {label} control")
        if page.viewport_size["height"] == 360:
            # At the equivalent of 200% zoom allow vertical scrolling.
            control.scroll_into_view_if_needed()
        rect = control.bounding_box()
        size = page.viewport_size
        for pos, extent in [("x", "width"), ("y", "height")]:
            if rect[pos] < 0 or rect[pos] + rect[extent] > size[extent] + 1:
                raise AssertionError(f"{label} clipped at {size}")
        control.click(trial=True)


class Distribution(unittest.TestCase):
    def test_output(self):
        audit(DIST)

    def test_stray_output_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            fixture = Path(folder) / "copy"
            shutil.copytree(DIST, fixture)
            audit(fixture)
            (fixture / ".private").write_text("synthetic")
            with self.assertRaisesRegex(AssertionError, "Unexpected output"):
                audit(fixture)


class Browser(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        audit(DIST)
        server = ThreadingHTTPServer(("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory=str(DIST)))
        Thread(target=server.serve_forever, daemon=True).start()
        cls.addClassCleanup(server.server_close)
        cls.addClassCleanup(server.shutdown)
        cls.url = f"http://127.0.0.1:{server.server_port}/"
        pw = sync_playwright().start()
        cls.addClassCleanup(pw.stop)
        cls.browser = pw.chromium.launch(executable_path=shutil.which("chromium") or shutil.which("google-chrome"))
        cls.addClassCleanup(cls.browser.close)

    def setUp(self):
        self.page = self.browser.new_page(locale="en-GB", timezone_id="UTC", reduced_motion="reduce")
        self.addCleanup(self.page.close)
        self.page.set_default_timeout(4000)
        self.page.clock.set_fixed_time("2026-01-12T10:23:00Z")
        self.page.goto(self.url)
        expect(self.page.get_by_role("button", name="Notes", exact=True)).to_be_visible()
        if Path("orbit/storage.js").exists():
            expect(self.page.locator("body")).to_have_attribute("data-storage", "saved")

    def test_clock_and_viewports(self):
        expect(self.page.locator("#time")).to_have_text("10:23")
        for width, height in ((1280, 720), (1440, 900), (360, 760), (640, 360)):
            with self.subTest(size=(width, height)):
                self.page.set_viewport_size({"width": width, "height": height})
                self.assertTrue(self.page.evaluate("document.documentElement.scrollWidth <= innerWidth"))
                check_dock(self.page)

    def test_keyboard(self):
        page = self.page
        field = page.get_by_role("combobox", name="Workspace")
        field.focus()
        page.keyboard.press("Tab")
        expect(page.get_by_role("button", name="New workspace", exact=True)).to_be_focused()
        page.keyboard.press("Enter")
        expect(page.locator("#new")).to_be_visible()
        page.keyboard.press("Escape")
        expect(page.get_by_role("button", name="New workspace", exact=True)).to_be_focused()
        page.keyboard.press("Tab")
        expect(page.get_by_role("button", name="Versions", exact=True)).to_be_focused()
        page.keyboard.press("Enter")
        expect(page.locator("#about")).to_be_visible()
        page.keyboard.press("Escape")
        expect(page.locator("#about")).to_be_hidden()

    def test_missing_control_is_rejected(self):
        check_dock(self.page)
        self.page.get_by_role("button", name="Tasks", exact=True).evaluate("element => element.remove()")
        with self.assertRaisesRegex(AssertionError, "Missing or duplicate Tasks"):
            check_dock(self.page)


if __name__ == "__main__":
    unittest.main()
