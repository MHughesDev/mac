"""Check user-facing portable backups for both client families on one origin."""

import json
import shutil
import subprocess
import sys
import unittest
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent


class WorkspaceBackups(unittest.TestCase):
    def test_backup(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        for family in ("desktop", "mobile"):
            client = root / family
            client.mkdir()
            source = (ROOT / "profiles.js").read_text(encoding="utf-8")
            if family == "mobile":
                source += """
                profiles.splice(0,profiles.length,{family:"mobile",version:26,id:"mobile-26-r1",
                    name:"Phone",features:"Test fixture"});
                """
            (client / "profiles.js").write_text(source, encoding="utf-8")
            subprocess.run(
                [sys.executable, ROOT / "orbit/build.py"], cwd=client, check=True
            )
        server = ThreadingHTTPServer(
            ("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory=str(root))
        )
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        Thread(target=server.serve_forever, daemon=True).start()
        with sync_playwright() as pw:
            browser = pw.chromium.launch(
                executable_path=shutil.which("chromium")
                or shutil.which("google-chrome")
            )
            page = browser.new_page()
            page.set_default_timeout(4000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.add_init_script("""(()=>{
                const family=location.pathname.split('/')[1];
                localStorage.setItem('orbit/'+family+'/1',JSON.stringify({index:0,items:[{
                    profile:family+'-26-r1',target:'26.0',name:'Daily',night:true,alt:false,
                    note:family+' <b>🔒</b>',tasks:[{done:false,text:'α'}],duration:22,
                    grant:'private',nativeId:'sensitive',start:Date.now()
                }]}));
            })()""")

            def snapshot(family):
                return page.evaluate(
                    """family=>new Promise((resolve,reject)=>{
                  const open=indexedDB.open('orbit/'+family+'/2');
                  open.onsuccess=()=>{
                    const db=open.result;
                    const tx=db.transaction(db.objectStoreNames);
                    const rows={};
                    for(const name of db.objectStoreNames){
                      const req=tx.objectStore(name).getAll();
                      req.onsuccess=()=>rows[name]=req.result;
                    }
                    tx.oncomplete=()=>{db.close();resolve(rows)};
                    tx.onabort=()=>reject(tx.error);
                  };
                })""",
                    family,
                )

            def click(name):
                page.get_by_role("button", name=name, exact=True).click()

            def upload(data):
                page.get_by_label("Import workspace").set_input_files(
                    {
                        "name": "copy.json",
                        "mimeType": "application/json",
                        "buffer": data,
                    }
                )

            def reject(data):
                upload(data)
                page.get_by_text("Import failed.", exact=False).wait_for()
                assert snapshot(family) == before

            for family in ("desktop", "mobile"):
                page.goto(f"http://127.0.0.1:{server.server_port}/{family}/dist/")
                click("Settings")
                page.wait_for_selector('body[data-storage="saved"]')
                before = snapshot(family)
                with page.expect_download() as info:
                    click("Export workspace")
                data = info.value.path().read_bytes()
                original = json.loads(data)
                item = original["workspaces"][original["activeId"]]
                self.assertFalse({"start", "nativeId", "grant", "layout"} & item.keys())
                self.assertEqual(item["notes"][0]["text"], family + " <b>🔒</b>")
                reject(b"{")
                reject(json.dumps(dict(original, schema=99)).encode())
                reject(json.dumps(dict(original, family="other")).encode())
                item["grant"] = True
                reject(json.dumps(original).encode())
                del item["grant"]
                item["tasks"][0]["id"] = item["id"]
                reject(json.dumps(original).encode())
                page.evaluate("""()=>{
                  window.put=IDBObjectStore.prototype.put;
                  IDBObjectStore.prototype.put=function(...args){
                    if(this.name==='documents') throw new DOMException('Full','QuotaExceededError');
                    return window.put.apply(this,args);
                  };
                }""")
                reject(data)
                page.evaluate("()=>{IDBObjectStore.prototype.put=window.put}")
                upload(data)
                page.wait_for_function(
                    "document.querySelector('#environment').options.length===2"
                )
                after = snapshot(family)
                first, second = after["metadata"][0]["order"]
                self.assertNotEqual(first, second)
                self.assertEqual(first, item["id"])
                self.assertEqual(second, after["metadata"][0]["activeId"])
                spaces = {row["id"]: row for row in after["workspaces"]}
                self.assertEqual(spaces[second]["name"], "Daily (2)")
                self.assertNotIn("start", spaces[second])
                self.assertNotEqual(
                    spaces[first]["tasks"][0]["id"], spaces[second]["tasks"][0]["id"]
                )
                self.assertNotEqual(
                    spaces[first]["activeNoteId"], spaces[second]["activeNoteId"]
                )
                self.assertEqual(len(after["documents"]), 2)
                self.assertEqual(
                    after["documents"][0]["text"], after["documents"][1]["text"]
                )
                if family == "desktop":
                    desktop = snapshot("desktop")
                else:
                    self.assertEqual(snapshot("desktop"), desktop)
            self.assertFalse(errors, errors)
            browser.close()
