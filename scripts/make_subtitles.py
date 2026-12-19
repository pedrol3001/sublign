"""Writes made-up subtitles as dialogue.srt, dialogue.ass and dialogue.sup.

Usage: make_subtitles.py MINUTES DIRECTORY

The text and the pictures are generated, so nothing here is copyrighted.
"""

import random
import struct
import sys
from pathlib import Path

ASS_HEADER = """[Script Info]
ScriptType: v4.00+

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, \
Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, \
Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,1,0,2,\
10,10,10,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""


def dialogue(minutes):
    dice = random.Random(7)
    time, number, cues = 4_000, 0, []
    while True:
        for _ in range(dice.randint(4, 20)):
            end = time + dice.randint(900, 4_200)
            if end > minutes * 60_000 - 2_000:
                return cues
            number += 1
            cues.append((time, end, f"Line {number}, as spoken."))
            time = end + dice.randint(80, 2_400)
        time += dice.randint(2_000, 15_000)


def clock(ms, separator, digits):
    fraction = ms % 1000 // 10 ** (3 - digits)
    return f"{ms // 3_600_000:02}:{ms // 60_000 % 60:02}:{ms // 1000 % 60:02}" \
        f"{separator}{fraction:0{digits}}"


def segment(ms, kind, data):
    return b"PG" + struct.pack(">IIBH", ms * 90, 0, kind, len(data)) + data


def picture(start, end, number):
    """One PGS picture of 8x8 pixels: shown at `start`, cleared at `end`."""
    window = struct.pack(">BBHHHH", 1, 0, 100, 100, 8, 8)
    lines = b"".join(bytes([0x00, 0x88, 0x01, 0x00, 0x00]) for _ in range(8))
    shown = struct.pack(">HHBHBBBB", 1920, 1080, 0x10, number * 2, 0x80, 0, 0, 1) \
        + struct.pack(">HBBHH", 0, 0, 0, 100, 100)
    cleared = struct.pack(">HHBHBBBB", 1920, 1080, 0x10, number * 2 + 1, 0, 0, 0, 0)
    pixels = struct.pack(">HBB", 0, 0, 0xC0) + (len(lines) + 4).to_bytes(3, "big") \
        + struct.pack(">HH", 8, 8) + lines
    return b"".join([
        segment(start, 0x16, shown),
        segment(start, 0x17, window),
        segment(start, 0x14, bytes([0, 0, 1, 235, 128, 128, 255])),
        segment(start, 0x15, pixels),
        segment(start, 0x80, b""),
        segment(end, 0x16, cleared),
        segment(end, 0x17, window),
        segment(end, 0x80, b""),
    ])


def main():
    minutes, directory = int(sys.argv[1]), Path(sys.argv[2])
    cues = dialogue(minutes)
    (directory / "dialogue.srt").write_text("".join(
        f"{i}\n{clock(a, ',', 3)} --> {clock(b, ',', 3)}\n{text}\n\n"
        for i, (a, b, text) in enumerate(cues, 1)), newline="\n")
    (directory / "dialogue.ass").write_text(ASS_HEADER + "".join(
        f"Dialogue: 0,{clock(a, '.', 2)[1:]},{clock(b, '.', 2)[1:]},Default,,0,0,0,,"
        f"{{\\i1}}{text}{{\\i0}}\n" for a, b, text in cues), newline="\n")
    (directory / "dialogue.sup").write_bytes(
        b"".join(picture(a, b, i) for i, (a, b, _) in enumerate(cues)))


main()
