"""Assemble a portable static site from the current client's profile catalog."""
from pathlib import Path
from shutil import copyfile


def build():
    root = Path(__file__).resolve().parent
    output = Path("dist")
    output.mkdir(exist_ok=True)
    for filename in ("index.html", "style.css", "app.js"):
        copyfile(root / filename, output / filename)
    copyfile("profiles.js", output / "profiles.js")


if __name__ == "__main__":
    build()
