#!/usr/bin/env python3
"""Generates the audio fixtures of wp-audio (run from any directory).

    python3 crates/wp-audio/tests/data/gen.py

Needs ffmpeg (libmp3lame, libvorbis, libopus) and mutagen. The fixtures are
committed; the tests never run this script. Every file holds the same signal
so tests can check content, not only lengths:

    stereo: left = 440 Hz sine, right = 660 Hz sine
    mono:   440 Hz sine
    amplitude 12000 / 32768, phase 0 at frame 0, 16 bit

Keep the whole directory under ~400 KB.
"""

import math
import os
import struct
import subprocess
import sys
import tempfile
import wave

from mutagen.mp4 import MP4, MP4FreeForm

HERE = os.path.dirname(os.path.abspath(__file__))
AMPLITUDE = 12000.0


def write_wav(path, rate, channels, frames):
    data = bytearray()
    for i in range(frames):
        for c in range(channels):
            freq = 440.0 if c == 0 else 660.0
            v = int(round(AMPLITUDE * math.sin(2.0 * math.pi * freq * i / rate)))
            data += struct.pack("<h", v)
    with wave.open(path, "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(bytes(data))


def ffmpeg(src, dst, *args):
    cmd = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-i", src,
           "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact",
           *args, dst]
    subprocess.run(cmd, check=True)


def add_itunsmpb(path, delay, padding, frames):
    """Adds the iTunes gapless tag (encoder delay, padding, exact length)."""
    text = " 00000000 %08X %08X %016X" % (delay, padding, frames)
    text += " 00000000" * 8
    f = MP4(path)
    f["----:com.apple.iTunes:iTunSMPB"] = [MP4FreeForm(text.encode("ascii"))]
    f.save()


def main():
    out = lambda name: os.path.join(HERE, name)
    with tempfile.TemporaryDirectory() as tmp:
        st44 = os.path.join(tmp, "st44.wav")   # 1 s, 44.1 kHz stereo
        mo48 = os.path.join(tmp, "mo48.wav")   # 1 s, 48 kHz mono
        write_wav(st44, 44100, 2, 44100)
        write_wav(mo48, 48000, 1, 48000)

        # Lossless.
        ffmpeg(st44, out("tone_44k_stereo.flac"), "-c:a", "flac")
        ffmpeg(mo48, out("tone_48k_mono.flac"), "-c:a", "flac")
        ffmpeg(st44, out("tone_44k_stereo_alac.m4a"), "-c:a", "alac")
        # Uncompressed (short: PCM is big).
        write_wav(out("tone_44k_stereo.wav"), 44100, 2, 11025)
        ffmpeg(mo48, out("tone_48k_mono.aiff"), "-t", "0.5", "-c:a", "pcm_s16be")

        # MP3: with a LAME Info tag (gapless), and without any (length by scan).
        ffmpeg(st44, out("tone_44k_stereo.mp3"), "-c:a", "libmp3lame", "-b:a", "128k")
        ffmpeg(st44, out("tone_44k_stereo_noinfo.mp3"), "-c:a", "libmp3lame", "-b:a", "128k",
               "-write_xing", "0", "-id3v2_version", "0")
        ffmpeg(mo48, out("tone_48k_mono.mp3"), "-c:a", "libmp3lame", "-b:a", "64k")

        # Ogg Vorbis.
        ffmpeg(st44, out("tone_44k_stereo.ogg"), "-c:a", "libvorbis", "-q:a", "4")
        ffmpeg(mo48, out("tone_48k_mono.ogg"), "-c:a", "libvorbis", "-q:a", "3")

        # AAC in MP4: ffmpeg writes the encoder delay as an edit list.
        ffmpeg(st44, out("tone_44k_stereo_aac.m4a"), "-c:a", "aac", "-b:a", "128k")
        # The same without the edit list but with the iTunes gapless tag, as
        # written by Apple's and Nero's encoders.
        plain = os.path.join(tmp, "plain.m4a")
        ffmpeg(mo48, plain, "-c:a", "aac", "-b:a", "64k")
        ffmpeg(plain, out("tone_48k_mono_aac_itunsmpb.m4a"), "-c:a", "copy",
               "-use_editlist", "0")
        packets = -(-(48000 + 1024) // 1024)
        add_itunsmpb(out("tone_48k_mono_aac_itunsmpb.m4a"), 1024,
                     packets * 1024 - 1024 - 48000, 48000)
        # Raw ADTS AAC: no length or delay information at all.
        ffmpeg(st44, out("tone_44k_stereo.aac"), "-c:a", "aac", "-b:a", "128k", "-f", "adts")

        # Not decodable by symphonia (fallback decoder tests).
        ffmpeg(mo48, out("tone_48k_mono.opus"), "-c:a", "libopus", "-b:a", "24k")

    total = 0
    for name in sorted(os.listdir(HERE)):
        size = os.path.getsize(out(name))
        total += size
        print("%8d  %s" % (size, name))
    print("%8d  total" % total)
    return 0


if __name__ == "__main__":
    sys.exit(main())
