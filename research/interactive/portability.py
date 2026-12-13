"""Compare two separately built native windows. This cannot prove binary compatibility."""
from hashlib import sha256
from pathlib import Path


def validate(native, candidate, appkit, win32, mac_sha, pe_sha):
    if sha256(native).hexdigest() != mac_sha or sha256(candidate).hexdigest() != pe_sha:
        raise ValueError("Unexpected build identity")
    if native[:4] != b'\xcf\xfa\xed\xfe' or candidate[:2] != b'MZ' or mac_sha == pe_sha:
        raise ValueError("Expected distinct Mach-O and Windows builds")
    if len(appkit) != 9 or appkit != win32:
        raise ValueError("Event, focus, text or window lifecycle mismatch")


def compare_frames(reference, captures):
    if len(reference) != 8 or len(captures) != 8:
        raise ValueError("Missing or extra client captures")
    for index, (mac, windows) in enumerate(zip(reference, captures)):
        if len(mac) != 192 * 112 * 4 or mac != windows:
            raise ValueError(f"Client pixel mismatch at step {index}")


def main():
    import os
    from PIL import Image

    mac, win = Path('evidence'), Path('windows')
    native = (mac / 'window').read_bytes()
    candidate = (win / 'window.exe').read_bytes()
    mac_sha = os.environ['APPKIT_SHA']
    pe_sha = os.environ['WIN32_SHA'].lower()
    appkit = (mac / 'native.tsv').read_text().splitlines()[1:]  # Mach-O entry checked on Mac only
    win32 = (win / 'native.tsv').read_text().splitlines()
    validate(native, candidate, appkit, win32, mac_sha, pe_sha)
    print('Native AppKit Mach-O SHA-256', mac_sha)
    print('Separate Win32 PE SHA-256', pe_sha)
    (win / 'builds.txt').write_text(f'AppKit Mach-O {mac_sha}\nWin32 PE {pe_sha}\n')
    reference, captures = [], []
    for path in sorted(mac.glob('normalized-*.png')):
        with Image.open(path) as frame:
            reference.append(frame.convert('RGBA').tobytes())
    for path in sorted(win.glob('frame-*.bgra')):
        # BI_RGB's fourth byte is reserved. Both client areas are opaque.
        image = Image.frombytes('RGB', (192, 112), path.read_bytes(), 'raw', 'BGRX').convert('RGBA')
        image.save(path.with_suffix('.png'))
        captures.append(image.tobytes())
    compare_frames(reference, captures)
    print('Matched 9 lifecycle records and 8 client frames from distinct binaries.')


if __name__ == '__main__':
    main()
