"""Separate native builds must match state and client pixels."""
import unittest
from hashlib import sha256

from research.interactive.portability import compare_frames, validate


class PortabilityTests(unittest.TestCase):
    def test_build_and_event_mismatch(self):
        mac, win = b'\xcf\xfa\xed\xfe', b'MZ'
        a, b = sha256(mac).hexdigest(), sha256(win).hexdigest()
        rows = list(range(9))
        validate(mac, win, rows, rows, a, b)
        for data, trace, digest in [(mac, rows, a), (win, rows, a), (win, rows[::-1], b)]:
            with self.assertRaises(ValueError):
                validate(mac, data, rows, trace, a, digest)

    def test_frame_mismatch(self):
        frames = [bytes(192*112*4)]*8
        compare_frames(frames, frames)
        changed = frames[:-1] + [frames[-1][:-1] + b'\xff']
        for captures in (frames[:-1], changed):
            with self.assertRaises(ValueError):
                compare_frames(frames, captures)
