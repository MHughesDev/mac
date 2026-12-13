"""Verify a CI-generated AppKit trace. Never launches an executable."""
from hashlib import sha256
from pathlib import Path
from PIL import Image
from gate import HEIGHT, WIDTH, STATES, frame_digest

root = Path('evidence')
layout = (root / 'layout.txt').read_text().splitlines()
entries = [int(line.split()[1]) for line in layout if line.strip().startswith('entryoff ')]
lines = (root / 'native.tsv').read_text().splitlines()
if len(entries) != 1 or lines[0] != f'entry\t{entries[0]}':
    raise ValueError('Observed main address does not match LC_MAIN')
events = ['open', 'click:40:30', 'key:52', 'key:50', 'key:127', 'key:51',
          'click:136:80', 'redraw', 'close']
if len(lines) != len(events) + 1:
    raise ValueError('Incomplete event trace')
frames = []
for index, (text, focus) in enumerate(STATES):
    expected = [str(index), text, focus, str(min(index, 6)), events[index]]
    if lines[index + 1].split('\t') != expected:
        raise ValueError(f'Unexpected event {lines[index + 1]}')
    filename = root / f'frame-{index}.png'
    if index == 8:
        if filename.exists():
            raise ValueError('Frame after close')
        break
    with Image.open(filename) as image:
        if image.size not in ((WIDTH, HEIGHT), (WIDTH*2, HEIGHT*2)):
            raise ValueError('Unexpected capture dimensions')
        frame = image.convert('RGBA').resize((WIDTH, HEIGHT), Image.Resampling.NEAREST)
        if frame.getextrema()[3] != (255, 255):
            raise ValueError('Transparent pixels')
        if index == 6:
            expected_image = Image.frombytes('RGBA', (WIDTH, HEIGHT), (root / 'expected.rgba').read_bytes())
            if frame.convert('L').point(lambda p: 255 if p > 128 else 0).tobytes() != expected_image.convert('L').point(lambda p: 255 if p > 128 else 0).tobytes():
                raise ValueError('Native capture does not match expected foreground geometry')
        frames.append(frame_digest(frame.tobytes()).hex())
        frame.save(root / f'normalized-{index}.png')
if len(set(frames[:7])) != 6 or frames[2] != frames[4] or frames[6] != frames[7]:
    raise ValueError('Stale frame or inconsistent redraw')
(root / 'pixels.sha256').write_text('\n'.join(frames) + '\n')
print('Executable SHA-256', sha256((root / 'window').read_bytes()).hexdigest())
print('AppKit entry', entries[0], 'verified 9 lifecycle records and 8 client captures')
