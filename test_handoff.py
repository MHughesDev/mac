"""Regression checks for the handoff validator, using disposable documentation."""
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
import unittest

from verify_handoff import verify


class HandoffTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        source = Path(__file__).resolve().parent
        for path in [*source.glob("*.md"), source / "LICENSE", source / "preview.png"]:
            shutil.copyfile(path, self.root / path.name)

    def test_complete_handoff(self):
        self.assertEqual(verify(self.root), [])

    def test_missing_required_document(self):
        (self.root / "VISION.md").unlink()
        self.assertIn("VISION.md", "\n".join(verify(self.root)))

    def test_missing_lane(self):
        tasks = self.root / "TASKS.md"
        text = tasks.read_text(encoding="utf-8")
        start = text.index("## Lane 6 ")
        end = text.index("\n## ", start)
        tasks.write_text(text[:start] + text[end:], encoding="utf-8")
        self.assertTrue(verify(self.root))

    def test_missing_relative_link_target(self):
        with (self.root / "README.md").open("a", encoding="utf-8") as stream:
            stream.write("\n[Runbook](absent-runbook.md)\n")
        self.assertIn("absent-runbook.md", "\n".join(verify(self.root)))
