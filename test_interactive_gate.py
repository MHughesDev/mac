"""Synthetic consistency tests only. These tests do not launch either GUI."""
from dataclasses import replace
from hashlib import sha256
import unittest

from research.interactive.gate import (
    HEIGHT, SCRIPT, STATES, WIDTH, Observation, Recording, compare, frame_digest,
)


class InteractiveEvidence(unittest.TestCase):
    def setUp(self):
        self.digest = sha256(b"synthetic").digest()
        rows = tuple(
            Observation(event, text, focus, None if event.kind == 'close' else
                        frame_digest(bytes([2 if index == 4 else min(index, 6)]) * (WIDTH * HEIGHT * 4)))
            for index, (event, (text, focus)) in enumerate(zip(SCRIPT, STATES))
        )
        self.native = Recording("appkit-arm64", self.digest, 4096, rows)
        self.replay = replace(self.native, backend="win32-x64")

    def check(self, replay):
        compare(self.native, replay, build_sha256=self.digest, lc_main=4096)

    def test_synthetic_agreement(self):
        self.check(self.replay)

    def test_requires_exact_executable_entry_and_backend(self):
        for change in (dict(backend="browser"), dict(entry_offset=4100),
                       dict(binary_sha256=sha256(b"other").digest()), dict(observed=())):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check(replace(self.replay, **change))

    def test_rejects_input_state_and_frame_divergence(self):
        for index, change in (
            (1, dict(event=replace(SCRIPT[1], x=41))), (3, dict(text="41")),
            (4, dict(focus="none")), (2, dict(pixels=bytes(32))),
            (7, dict(pixels=bytes(32))), (8, dict(pixels=bytes(32))),
        ):
            rows = list(self.replay.observed)
            rows[index] = replace(rows[index], **change)
            with self.subTest(index=index), self.assertRaises(ValueError):
                self.check(replace(self.replay, observed=tuple(rows)))
        with self.assertRaises(ValueError):
            frame_digest(bytes(16 * 16))
