#!/usr/bin/env python3
"""Generates the FLAC fixtures for wp_core::library (crates/wp-core/src/library_tests.rs).

Run from anywhere:  python3 -I crates/wp-core/tests/data/library/gen.py
Needs ffmpeg (flac encoder) and python3-mutagen. The output is committed, so
the tests never need these tools.

The MP3 fixtures of the library tests are built at test time from
tests/data/tags/base.mp3 (an ID3v2.4 tag is written by the test itself);
only FLAC files with Vorbis comments are made here. Audio: sine tones at
8 kHz mono, to keep the set small. Every title and name below is invented.
"""
import os
import subprocess

from mutagen.flac import FLAC

OUT = os.path.dirname(os.path.abspath(__file__))


def P(*a):
    return os.path.join(OUT, *a)


def ff(seconds, dst):
    subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                    "-f", "lavfi", "-i", f"sine=frequency=440:duration={seconds}:sample_rate=8000",
                    "-ac", "1", "-map_metadata", "-1", "-fflags", "+bitexact",
                    "-flags:a", "+bitexact", "-c:a", "flac", "-compression_level", "8", dst],
                   check=True)


def flac(name, seconds, **tags):
    f = P(name)
    ff(seconds, f)
    a = FLAC(f)
    a.clear()
    for k, v in tags.items():
        a[k.upper()] = str(v)
    a.save(padding=lambda info: 0)


# A 3-second CUE image: the sheet (written by the tests) splits it into
# three one-second tracks. The file's own tags only carry a date.
flac("image3s.flac", 3, date="1998")

# A multi-disc album with an album artist (the tests place these in CD1 / CD2
# sub-folders).
BOX = dict(artist="Iris Vale", album="Lantern Box", albumartist="Iris Vale", date="2015")
flac("box_d1_t1.flac", 1, title="Box One", discnumber=1, tracknumber=1, **BOX)
flac("box_d1_t2.flac", 1, title="Box Two", discnumber=1, tracknumber=2, **BOX)
flac("box_d2_t1.flac", 1, title="Box Three", discnumber=2, tracknumber=1, **BOX)
print("ok")
