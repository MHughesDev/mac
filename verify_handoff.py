"""Check Orbit's top-level handoff documents offline with Python 3.10+."""

import argparse
from pathlib import Path
import re
import sys
from urllib.parse import unquote, urlsplit


REQUIRED = (
    "START_HERE.md", "README.md", "AGENTS.md", "ARCHITECTURE.md", "COMPATIBILITY.md",
    "DECISIONS.md", "DESIGN.md", "INTEGRATION.md", "ROADMAP.md",
    "TASKS.md", "TESTING.md", "VISION.md",
)
LANE = re.compile(r"^##\s+Lane\s+(\d+)\b")
LINK = re.compile(r'(?<!!)\[[^\]]*\]\(\s*(?:<([^>]+)>|([^\s)]+))')


def verify(root: Path) -> list[str]:
    """Return all handoff failures, without requesting external URLs."""
    root = root.resolve()
    errors = []
    lanes = []
    for name in REQUIRED:
        path = root / name
        try:
            content = path.read_text(encoding="utf-8")
        except (OSError, UnicodeError) as exc:
            errors.append(f"{name}: missing or unreadable document ({exc})")
            continue
        if not content.strip():
            errors.append(f"{name}: empty document")
        fence = None
        for number, line in enumerate(content.splitlines(), 1):
            if fence:
                if line.strip().startswith(fence):
                    fence = None
                continue
            if line.lstrip().startswith(("```", "~~~")):
                fence = line.lstrip()[:3]
                continue
            if name == "TASKS.md" and (match := LANE.match(line)):
                lanes.append(match[1])
            for link in LINK.finditer(re.sub(r"`[^`]*`", "", line)):
                href = link[1] or link[2]
                try:
                    url = urlsplit(href)
                    if url.scheme or url.netloc or not url.path:
                        continue
                    target = (path.parent / unquote(url.path)).resolve()
                    if target.is_relative_to(root) and target.exists():
                        continue
                except (OSError, RuntimeError, ValueError):
                    pass
                errors.append(f"{name}:{number}: broken local link {href}")
    if sorted(lanes) != list("123456"):
        errors.append(f"TASKS.md: expected lanes 1 through 6 exactly once, found {lanes}")
    return errors


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, nargs="?", default=Path(__file__).resolve().parent)
    errors = verify(parser.parse_args().root)
    if errors:
        print(*errors, sep="\n", file=sys.stderr)
        sys.exit(1)
    print("Handoff documents, local links and six task lanes verified.")
