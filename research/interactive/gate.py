"""Offline consistency checks for the reviewed counter-window experiment.

The caller supplies observations from trusted, separate recorders. No executable
or external file is accepted here. Matching records cannot attest their origin.
"""
from dataclasses import dataclass
from hashlib import sha256


@dataclass(frozen=True)
class Event:
    kind: str
    x: int = 0
    y: int = 0
    key: str = ""


# Focus the field, type 42, correct to 43, then click + and force a redraw.
SCRIPT = (
    Event("open"), Event("click", 40, 30), Event("key", key="4"),
    Event("key", key="2"), Event("key", key="Backspace"), Event("key", key="3"),
    Event("click", 136, 80), Event("redraw"), Event("close"),
)
STATES = (
    ("", "none"), ("", "field"), ("4", "field"), ("42", "field"),
    ("4", "field"), ("43", "field"), ("44", "increment"),
    ("44", "increment"), ("44", "none"),
)
WIDTH, HEIGHT = 192, 112


@dataclass(frozen=True)
class Observation:
    event: Event
    text: str
    focus: str
    # Hash the actual presented client pixels. No frame after close.
    pixels: bytes | None


@dataclass(frozen=True)
class Recording:
    backend: str
    binary_sha256: bytes
    entry_offset: int
    observed: tuple[Observation, ...]


def frame_digest(rgba: bytes) -> bytes:
    if len(rgba) != WIDTH * HEIGHT * 4:
        raise ValueError("Expected one full RGBA8 frame")
    return sha256(rgba).digest()


def compare(native: Recording, replay: Recording, *, build_sha256: bytes, lc_main: int) -> None:
    """Reject inconsistent traces. Platform and provenance review are separate."""
    if (native.backend, replay.backend) != ("appkit-arm64", "win32-x64"):
        raise ValueError("Expected independent native window backends")
    if len(build_sha256) != 32 or build_sha256 == bytes(32):
        raise ValueError("Missing build digest")
    if not 0 < lc_main < 1 << 20 or lc_main % 4:
        raise ValueError("Invalid LC_MAIN offset")
    for recording in (native, replay):
        if recording.binary_sha256 != build_sha256:
            raise ValueError("Different executable")
        if recording.entry_offset != lc_main:
            raise ValueError("Missing executable entry")
        if len(recording.observed) != len(SCRIPT):
            raise ValueError("Incomplete window lifecycle")
        for index, row in enumerate(recording.observed):
            if row.event != SCRIPT[index] or (row.text, row.focus) != STATES[index]:
                raise ValueError(f"Unexpected event or state at {index}")
            if row.event.kind == "close":
                if row.pixels is not None:
                    raise ValueError("Frame after close")
            elif not isinstance(row.pixels, bytes) or len(row.pixels) != 32:
                raise ValueError("Missing presented frame digest")
        frames = [row.pixels for row in recording.observed]
        if len(set(frames[:7])) != 6 or frames[2] != frames[4] or frames[6] != frames[7]:
            raise ValueError("Stale frame or inconsistent redraw")
    if native.observed != replay.observed:
        raise ValueError("Native and interpreted frames differ")
