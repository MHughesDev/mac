"""Compatibility of a pinned public client with desktop and mobile on one origin."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from inspect import signature
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import unittest

from playwright.sync_api import sync_playwright

from orbit import host

ROOT = Path(__file__).resolve().parent
FIXTURE = ROOT / 'tests/fixture/v1'


class ClientV1(unittest.TestCase):
    def test_host_contract(self):
        self.assertTrue(issubclass(host.HostError, RuntimeError))
        signature(host.developer_dir).bind()
        signature(host.run).bind("example", "--version", timeout=5)
        self.assertEqual(signature(host.run).parameters['timeout'].default, 30)

    def test_client_families(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        for family in ('desktop', 'mobile'):
            client = root / family
            client.mkdir()
            shutil.copyfile(FIXTURE / 'client.js', client / 'client.js')
            source = (ROOT / 'profiles.js').read_text(encoding='utf-8')
            if family == 'mobile':
                source += """
                    profiles.splice(0, profiles.length, ...[17,18,26].map(version => ({
                        family:"mobile", id:"mobile-"+version+"-r1", version,
                        name:"Test phone", features:"Mobile fixture"
                    })));
                """
            (client / 'profiles.js').write_text(source, encoding='utf-8')
            subprocess.run([
                'node', '-e', 'require("./orbit/catalog-contract.cjs").validateCatalog('
                'require(process.argv[1]),process.argv[2])', client / 'profiles.js', family
            ], cwd=ROOT, check=True)
            subprocess.run([sys.executable, ROOT / 'orbit/build.py'], cwd=client, check=True)
        handler = partial(SimpleHTTPRequestHandler, directory=str(root))
        server = ThreadingHTTPServer(('127.0.0.1', 0), handler)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        Thread(target=server.serve_forever, daemon=True).start()

        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=shutil.which('chromium') or shutil.which('google-chrome'))
            page = browser.new_page()
            page.set_default_timeout(5000)
            errors = []
            page.on('pageerror', lambda exc: errors.append(str(exc)))

            def visit(family):
                page.goto(f'http://127.0.0.1:{server.server_port}/{family}/dist/')
                page.wait_for_function('!!window.contract')
                first = page.evaluate('contract.first')
                self.assertEqual(first['family'], family)
                self.assertEqual(set(first), {'family', 'profile', 'index', 'active', 'tools', 'workspaces'})
                workspace = first['workspaces'][first['index']]
                self.assertEqual(set(workspace), {'name', 'index', 'profile', 'id', 'target'})
                self.assertEqual(workspace['profile'], first['profile'])
                self.assertTrue(workspace['id'])
                return first

            originals = {}
            for family in ('desktop', 'mobile'):
                first = visit(family)
                self.assertEqual(len(first['workspaces']), 1)
                originals[family] = first['workspaces'][0]['id']
                page.click('#add')
                page.fill('#title', family + ' test')
                page.click('#create .primary')
                self.assertEqual(page.evaluate('contract.first'), first)
                changes = page.evaluate("""() => {
                    const {api, first} = contract;
                    const events = [];
                    const off = api.subscribe(s => events.push([s.index, s.active]));
                    api.open('Notes');
                    api.home();
                    api.switch(first.workspaces[0].id);
                    off();
                    api.switch(1);
                    return events;
                }""")
                self.assertEqual(changes, [[1, 'Notes'], [1, None], [0, None]])
                page.wait_for_selector('body[data-storage=saved]')
            self.assertNotEqual(originals['desktop'], originals['mobile'])
            for family, original in originals.items():
                first = visit(family)
                self.assertEqual(first['index'], 1)
                self.assertEqual(len(first['workspaces']), 2)
                self.assertEqual(first['workspaces'][0]['id'], original)
                self.assertEqual(first['workspaces'][1]['name'], family + ' test')
            self.assertFalse(errors)
            browser.close()
