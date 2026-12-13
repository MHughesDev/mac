"""Exercise the shared build against a small offline mobile catalog and overlay."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import unittest

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent


class OverlayTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        # Exercise the real shell without depending on a sibling checkout.
        catalog = (ROOT / 'profiles.js').read_text(encoding='utf-8')
        (self.root / 'profiles.js').write_text(
            catalog.replace('desktop', 'mobile'), encoding='utf-8')
        for name in ('client.js', 'client.css'):
            shutil.copyfile(ROOT / 'tests/fixture' / name, self.root / name)
        self.dist = self.root / 'dist'

    def build(self):
        subprocess.run([sys.executable, ROOT / 'orbit/build.py'], cwd=self.root, check=True)
        return (self.dist / 'index.html').read_text(encoding='utf-8')

    def test_only_explicit_assets_and_no_stale_overlay(self):
        (self.root / 'other.js').write_text('throw Error()')
        html = self.build()
        self.assertEqual((self.dist / 'tokens.css').read_bytes(), (ROOT / 'orbit/tokens.css').read_bytes())
        assets = ['tokens.css', 'style.css', 'tools.css', 'windows.css', 'client.css', 'profiles.js', 'storage.js', 'tools.js', 'windows.js', 'app.js', 'client.js']
        self.assertEqual(sorted(assets, key=html.index), assets)
        self.assertFalse((self.dist / 'other.js').exists())
        for name in ('client.css', 'client.js'):
            self.assertEqual(html.count(name), 1)
            (self.root / name).unlink()
            html = self.build()
            self.assertNotIn(name, html)
            self.assertFalse((self.dist / name).exists())

    def test_mobile_overlay(self):
        self.build()
        handler = partial(SimpleHTTPRequestHandler, directory=str(self.dist))
        server = ThreadingHTTPServer(('127.0.0.1', 0), handler)
        Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=shutil.which('chromium') or shutil.which('google-chrome'))
            page = browser.new_page()
            errors = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.goto(f'http://127.0.0.1:{server.server_port}/')
            page.wait_for_selector(".fixture-heading")
            self.assertEqual(page.locator('.fixture-heading').count(), 1)
            self.assertFalse(page.locator('.clock').is_visible())
            page.evaluate("""() => {
                const first = fixture.snapshot()
                if (!Object.isFrozen(first.workspaces[0]) || first.family !== 'mobile') throw Error()
                for (const call of [
                    () => Orbit.mountClient(2, () => {}),
                    () => Orbit.mountClient(1, () => {}),
                    () => fixture.open('bogus'),
                    () => fixture.switch(-1)
                ]) {
                    let rejected = false
                    try { call() } catch { rejected = true }
                    if (!rejected) throw Error('invalid request accepted')
                }
                const changes = []
                const off = fixture.subscribe(s => changes.push(s.active))
                fixture.open('Notes')
                off()
                fixture.home()
                if (changes.length !== 1 || changes[0] !== 'Notes') throw Error()
            }""")
            for dismiss in ('Escape', 'Close'):
                page.locator('.apps [title=Notes]').press('Enter')
                if dismiss == 'Escape':
                    page.keyboard.press('Escape')
                else:
                    page.locator('.close').press('Enter')
                self.assertEqual(page.evaluate('document.activeElement.title'), 'Notes')
            page.click('#add')
            page.fill('#title', 'New desk')
            page.click('#create .primary')
            self.assertEqual(page.inner_text('.fixture-heading'), 'New desk')
            page.evaluate('fixture.switch(0)')
            self.assertEqual(page.inner_text('.fixture-heading'), 'My phone')
            page.click('#info')
            page.fill('#compare-target', '17.5')
            page.fill('#min', '18')
            self.assertIn('Below', page.inner_text('#check'))
            page.click('#about .primary')
            page.click('#info')
            self.assertEqual(page.input_value('#compare-target'), '26.0')
            self.assertFalse(errors)
            browser.close()
