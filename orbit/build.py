"""Build the shared shell and optional reviewed overlays from a client root."""
from pathlib import Path
from shutil import copyfile
from tempfile import TemporaryDirectory


def build():
    root = Path(__file__).resolve().parent
    output = Path("dist")
    if output.is_symlink():
        raise ValueError("Refusing to build into a linked directory")
    output.mkdir(exist_ok=True)
    # Shared assets come only from the pinned shell, overlays only from the client.
    optional = {
        "tokens": (root / "tokens.css", '<link rel="stylesheet" href="tokens.css">'),
        "client-style": (Path("client.css"), '<link rel="stylesheet" href="client.css">'),
        "client-script": (Path("client.js"), '<script src="client.js"></script>'),
    }
    with TemporaryDirectory(dir=output.parent) as directory:
        stage = Path(directory)
        html = (root / "index.html").read_text(encoding="utf-8")
        for source in (root / "style.css", root / "app.js", root / "windows.js", root / "windows.css", root / "storage.js", root / "tools.js", root / "tools.css", Path("profiles.js")):
            copyfile(source, stage / source.name)
        for marker, (path, tag) in optional.items():
            if path.is_symlink():
                raise ValueError(f"Expected a regular file for {path.name}")
            if path.exists():
                copyfile(path, stage / path.name)
            html = html.replace(f"<!-- {marker} -->", tag if path.exists() else "")
        (stage / "index.html").write_text(html, encoding="utf-8")
        # Only remove obsolete files owned by the builder. Never erase unrelated data.
        for path, _ in optional.values():
            if not (stage / path.name).exists():
                (output / path.name).unlink(missing_ok=True)
        for path in stage.iterdir():
            path.replace(output / path.name)


if __name__ == "__main__":
    build()
