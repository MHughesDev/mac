"""Compare the two trusted recordings using the same Mach-O identity."""
import os
from hashlib import sha256
from pathlib import Path
from PIL import Image
from gate import HEIGHT, WIDTH, SCRIPT, Observation, Recording, compare, frame_digest

mac, win = Path("evidence"), Path("windows")
native = sha256((mac / "window").read_bytes()).digest()
if native.hex() != os.environ["APPKIT_SHA"]:
    raise ValueError("Wrong native artifact")
print("Guest Mach-O SHA-256", native.hex())
print("Win32 host PE SHA-256", sha256((win / "host.exe").read_bytes()).hexdigest())


def capture(directory, backend):
    lines = (directory / "native.tsv").read_text().splitlines()
    if len(lines) != 10 or not lines[0].startswith('entry\t'):
        raise ValueError("Missing entry or unexpected trace size")
    rows = []
    frames = sorted(directory.glob("normalized-*.png" if directory == mac else "frame-*.bgra"))
    if len(frames) != 8:
        raise ValueError("Wrong number of frames")
    for i, (event, line) in enumerate(zip(SCRIPT, lines[1:])):
        index, text, focus, count, raw = line.split("\t")
        if int(index) != i or int(count) != min(i, 6):
            raise ValueError("Invalid responder sequence")
        digest = None
        if i < 8:
            if directory == mac:
                with Image.open(frames[i]) as image:
                    frame = image.convert("RGBA")
            else:
                frame = Image.frombytes("RGB", (WIDTH, HEIGHT), frames[i].read_bytes(),
                                        "raw", "BGRX").convert("RGBA")
                frame.save(frames[i].with_suffix(".png"))
            digest = frame_digest(frame.tobytes())
        rows.append(Observation(event, text, focus, digest))
    return Recording(backend, native, int(lines[0].split()[1]), tuple(rows)), lines


reference, left = capture(mac, "appkit-arm64")
candidate, right = capture(win, "win32-x64")
if left != right:
    raise ValueError("Different entry or raw event sequence")
entry, = [int(line.split()[1]) for line in (mac / 'layout.txt').read_text().splitlines()
          if line.strip().startswith('entryoff ')]
compare(reference, candidate, build_sha256=native, lc_main=entry)
print(f"LC_MAIN {entry} matched 9 lifecycle records and all 8 client frames")
