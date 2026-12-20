#!/usr/bin/env python3
"""Generates the tag-reading fixtures for wp_core::tags (crates/wp-core/src/tags_tests.rs).

Run from anywhere:  python3 -I crates/wp-core/tests/data/tags/gen.py
Needs ffmpeg (libmp3lame, libvorbis, libopus, aac, flac, wmav2) and python3-mutagen.
The output is committed, so the tests never need these tools.

Audio: one-second (WAV / AIFF: half-second) sine tones at low rates, to keep
the set small. Every title, name and lyric line below is invented.
"""
import base64
import os
import shutil
import struct
import subprocess
import sys

from mutagen.aiff import AIFF
from mutagen.apev2 import APEv2, APEValue, BINARY
from mutagen.flac import FLAC, Picture
from mutagen.id3 import (APIC, ID3, SYLT, TALB, TDRC, TIT2, TPE1, TPE2, TPOS,
                         TRCK, TYER, USLT)
from mutagen.mp4 import MP4, MP4Cover
from mutagen.oggopus import OggOpus
from mutagen.oggvorbis import OggVorbis
from mutagen.wave import WAVE

OUT = os.path.dirname(os.path.abspath(__file__))
TMP = os.path.join(OUT, "_tmp")


def P(*a):
    return os.path.join(OUT, *a)


def T(*a):
    return os.path.join(TMP, *a)


def ff(args, dst):
    subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y"]
                   + args + [dst], check=True)


def sine(rate, seconds, channels):
    return ["-f", "lavfi", "-i", f"sine=frequency=440:duration={seconds}:sample_rate={rate}",
            "-ac", str(channels), "-map_metadata", "-1", "-fflags", "+bitexact",
            "-flags:a", "+bitexact"]


NO_PAD = dict(padding=lambda info: 0)

os.makedirs(TMP, exist_ok=True)
ff(sine(22050, 1, 2) + ["-c:a", "libmp3lame", "-b:a", "32k", "-id3v2_version", "0",
                        "-write_id3v1", "0"], P("base.mp3"))
ff(sine(8000, 1, 2) + ["-c:a", "flac", "-compression_level", "8"], T("base.flac"))
ff(sine(22050, 1, 2) + ["-c:a", "libvorbis", "-q:a", "0"], T("base.ogg"))
ff(sine(48000, 1, 2) + ["-c:a", "libopus", "-b:a", "12k"], T("base.opus"))
ff(sine(22050, 1, 2) + ["-c:a", "aac", "-b:a", "24k"], T("base.m4a"))
ff(sine(22050, 1, 2) + ["-c:a", "wmav2", "-b:a", "32k"], P("tagged.wma"))
ff(sine(8000, 0.5, 1) + ["-c:a", "pcm_s16le"], P("base.wav"))
ff(sine(8000, 0.5, 1) + ["-c:a", "pcm_s16be"], T("base.aiff"))
IMG = ["-f", "lavfi", "-i", "color=c=red:s=8x8", "-frames:v", "1", "-update", "1",
       "-fflags", "+bitexact", "-flags", "+bitexact"]
ff(IMG, P("img.jpg"))
ff(IMG, P("img.png"))
jpg = open(P("img.jpg"), "rb").read()
png = open(P("img.png"), "rb").read()


def copy(src, dst):
    shutil.copyfile(src if os.path.isabs(src) else P(src), P(dst))
    return P(dst)


def raw(s, enc):
    """Legacy bytes smuggled through a Latin-1 str (what old software wrote)."""
    return s.encode(enc).decode("latin-1")


def id3v1(path, title, artist, album, track, pad=b"\0", year=b"2004"):
    def field(b, n):
        return b[:n] + pad * max(0, n - len(b))
    block = b"TAG" + field(title, 30) + field(artist, 30) + field(album, 30) + year + field(b"", 28)
    block += b"\0" + bytes([track]) + b"\xff"
    with open(path, "ab") as f:
        f.write(block)


# 1. ID3v2.4 UTF-8 with CJK in all three scripts, album fields
f = copy("base.mp3", "utf8_v24.mp3")
t = ID3()
t.add(TIT2(encoding=3, text="星河夜行")); t.add(TPE1(encoding=3, text="林小舟"))
t.add(TALB(encoding=3, text="하늘빛 노래 ひかりの歌")); t.add(TRCK(encoding=3, text="3/10"))
t.add(TPE2(encoding=3, text="群星合唱团")); t.add(TPOS(encoding=3, text="2/3"))
t.add(TDRC(encoding=3, text="2004-08-03"))
t.save(f, v2_version=4, **NO_PAD)

# 2-4. ID3v2.3 frames declared Latin-1 holding GBK / Big5 / Shift-JIS bytes
for name, enc, ti, ar, al in [("gbk_v23.mp3", "gbk", "东风笛", "陈墨言", "叶影集"),
                              ("big5_v23.mp3", "cp950", "東風笛", "陳墨言", "葉影集"),
                              ("sjis_v23.mp3", "cp932", "さくらみち", "森川ユキ", "夏のかけら")]:
    f = copy("base.mp3", name)
    t = ID3()
    t.add(TIT2(encoding=0, text=raw(ti, enc))); t.add(TPE1(encoding=0, text=raw(ar, enc)))
    t.add(TALB(encoding=0, text=raw(al, enc))); t.add(TPE2(encoding=0, text=raw(ar, enc)))
    t.add(TPOS(encoding=0, text="1")); t.add(TYER(encoding=0, text="2003"))
    t.add(TRCK(encoding=0, text="11"))
    t.save(f, v2_version=3, **NO_PAD)

# 5. Western Windows-1252 frames must stay as they are
f = copy("base.mp3", "latin_v23.mp3")
t = ID3()
t.add(TIT2(encoding=0, text=raw("Don’t Wait – Café Noir", "cp1252")))
t.add(TPE1(encoding=0, text=raw("Renée & Zoë Müller", "cp1252")))
t.add(TALB(encoding=0, text=raw("Sólveig: Ágætis morgunn", "cp1252")))
t.save(f, v2_version=3, **NO_PAD)

# 6. ID3v1 only: GBK with the album cut in the middle of a character at byte
# 30; space-padded GBK; Western
f = copy("base.mp3", "v1_gbk.mp3")
id3v1(f, "东风笛".encode("gbk"), "陈墨言".encode("gbk"), ("Q" + "山水间" * 6).encode("gbk"), 7)
f = copy("base.mp3", "v1_gbk_spaces.mp3")
id3v1(f, "青石桥".encode("gbk"), "陈墨言".encode("gbk"), b"", 1, pad=b" ")
f = copy("base.mp3", "v1_latin.mp3")
id3v1(f, "Jóga Blá".encode("cp1252"), "Björn Ås".encode("cp1252"), b"Homeland", 2)

# 7. ID3v2 title only + ID3v1 with artist: v2 wins, v1 fills the gap
f = copy("base.mp3", "v2_v1_merge.mp3")
t = ID3(); t.add(TIT2(encoding=1, text="晴川")); t.save(f, v2_version=3, **NO_PAD)
id3v1(f, "不对".encode("gbk"), "陈墨言".encode("gbk"), b"", 0)

# 8. Mojibake stored in a UTF-16 frame by old converters
f = copy("base.mp3", "utf16_mojibake.mp3")
t = ID3(); t.add(TIT2(encoding=1, text=raw("稻田风", "gbk"))); t.save(f, v2_version=3, **NO_PAD)

# 8b. ID3v2 APIC: back cover first, front cover second
f = copy("base.mp3", "apic.mp3")
t = ID3()
t.add(APIC(encoding=3, mime="image/jpeg", type=4, desc="back", data=jpg))
t.add(APIC(encoding=3, mime="image/png", type=3, desc="front", data=png))
t.save(f, v2_version=3, **NO_PAD)

# 9. FLAC: Vorbis comments, back cover first, then front cover
f = copy(T("base.flac"), "tagged.flac")
a = FLAC(f)
a["TITLE"] = "夜航船"; a["ARTIST"] = "陈墨言"; a["ALBUM"] = "十一月的河"; a["TRACKNUMBER"] = "5"
a["ALBUMARTIST"] = "陈墨言"; a["DISCNUMBER"] = "2"; a["DATE"] = "2005-11-01"
a["LYRICS"] = "[00:01.00]灯火落在河面上\n[00:03.00]风把旧信吹远了"
for typ, data, mime in [(4, jpg, "image/jpeg"), (3, png, "image/png")]:
    pic = Picture(); pic.type = typ; pic.mime = mime; pic.data = data
    pic.width = pic.height = 8; pic.depth = 24
    a.add_picture(pic)
a.save(**NO_PAD)

# 10. Ogg Vorbis: METADATA_BLOCK_PICTURE, UNSYNCEDLYRICS, mojibake album fields
f = copy(T("base.ogg"), "tagged.ogg")
a = OggVorbis(f)
pic = Picture(); pic.type = 3; pic.mime = "image/jpeg"; pic.data = jpg
pic.width = pic.height = 8; pic.depth = 24
a["METADATA_BLOCK_PICTURE"] = [base64.b64encode(pic.write()).decode("ascii")]
a["TITLE"] = "Ogg Title"; a["ARTIST"] = "Sólrún Ås"; a["ALBUM"] = raw("稻田风", "gbk")
a["ALBUM ARTIST"] = raw("陈墨言", "gbk"); a["DISCNUMBER"] = "3/4"
a["UNSYNCEDLYRICS"] = "plain line 1\r\nplain line 2"
a.save()

# 10b. Opus: Vorbis comments with album fields and lyrics
f = copy(T("base.opus"), "tagged.opus")
a = OggOpus(f)
a["TITLE"] = "Opus 标题"; a["ARTIST"] = "歌手乙"; a["ALBUM"] = "海边"
a["ALBUMARTIST"] = "合唱团"; a["DISCNUMBER"] = "1/1"; a["DATE"] = "2009"
a["TRACKNUMBER"] = "4/12"; a["LYRICS"] = "opus lyrics"
a.save()

# 11. M4A: covr + ©lyr + album fields
f = copy(T("base.m4a"), "tagged.m4a")
a = MP4(f)
a["\xa9nam"] = "M4A 标题"; a["\xa9ART"] = "歌手"; a["\xa9alb"] = "专辑"; a["trkn"] = [(2, 9)]
a["aART"] = "专辑歌手"; a["disk"] = [(1, 2)]; a["\xa9day"] = "2006"
a["covr"] = [MP4Cover(png, imageformat=MP4Cover.FORMAT_PNG)]
a["\xa9lyr"] = "m4a lyrics\r歌词"
a.save()

# 12-15. Lyrics in ID3v2
f = copy("base.mp3", "lyrics_sylt.mp3")
t = ID3(); t.add(USLT(encoding=3, lang="chi", desc="", text="plain uslt"))
t.add(SYLT(encoding=3, lang="chi", format=2, type=1, desc="",
           text=[("第一行", 1000), ("第二行", 65432)]))
t.save(f, v2_version=4, **NO_PAD)
f = copy("base.mp3", "lyrics_uslt.mp3")
t = ID3(); t.add(USLT(encoding=0, lang="chi", desc="", text=raw("第一行歌词\r\n第二行歌词", "gbk")))
t.save(f, v2_version=3, **NO_PAD)
f = copy("base.mp3", "lyrics_syllables.mp3")
t = ID3(); t.add(SYLT(encoding=1, lang="eng", format=2, type=1, desc="",
                      text=[("Hel", 1000), ("lo ", 1500), ("\nWor", 3000), ("ld", 3500)]))
t.save(f, v2_version=3, **NO_PAD)
f = copy("base.mp3", "lyrics_uslt_lrc.mp3")
t = ID3(); t.add(USLT(encoding=3, lang="eng", desc="", text="[00:00.50]a\n[00:01.00]b"))
t.add(SYLT(encoding=3, lang="eng", format=2, type=1, desc="", text=[("x", 1)]))
t.add(SYLT(encoding=3, lang="eng", format=1, type=1, desc="", text=[("frames", 1)]))
t.save(f, v2_version=4, **NO_PAD)

# 16. MP3 with only an APEv2 tag: mojibake title, binary front cover, lyrics
f = copy("base.mp3", "ape_tag.mp3")
a = APEv2()
a["Title"] = raw("稻田风", "gbk"); a["Artist"] = "陈墨言"; a["Track"] = "6/9"
a["Album Artist"] = raw("陈墨言", "gbk"); a["Disc"] = "4/5"; a["Year"] = "2007"
a["Cover Art (Front)"] = APEValue(b"cover.jpg\x00" + jpg, BINARY)
a["Lyrics"] = "ape lyrics"
a.save(f)

# 17. WAV with a RIFF INFO chunk in GBK
f = copy("base.wav", "info_gbk.wav")


def info_item(cid, b):
    b += b"\0"
    if len(b) % 2:
        b += b"\0"
    return cid + struct.pack("<I", len(b)) + b


info = (b"INFO" + info_item(b"INAM", "青石桥".encode("gbk")) + info_item(b"IART", "陈墨言".encode("gbk"))
        + info_item(b"IPRD", "雨后的城".encode("gbk")) + info_item(b"ICRD", b"2001")
        + info_item(b"IPRT", b"8"))
data = open(f, "rb").read() + b"LIST" + struct.pack("<I", len(info)) + info
data = data[:4] + struct.pack("<I", len(data) - 8) + data[8:]
open(f, "wb").write(data)

# 18. WAV with an ID3v2 chunk
f = copy("base.wav", "id3.wav")
a = WAVE(f); a.add_tags()
a.tags.add(TIT2(encoding=3, text="WAV 标题")); a.tags.add(TPE1(encoding=3, text="WAV 歌手"))
a.tags.add(TPE2(encoding=3, text="WAV 专辑歌手")); a.tags.add(TPOS(encoding=3, text="1/2"))
a.tags.add(TDRC(encoding=3, text="2010")); a.tags.add(TRCK(encoding=3, text="12"))
a.save(v2_version=4, **NO_PAD)

# 19. AIFF with an ID3v2 chunk
f = copy(T("base.aiff"), "tagged.aiff")
a = AIFF(f); a.add_tags()
a.tags.add(TIT2(encoding=3, text="AIFF 标题")); a.tags.add(TPE1(encoding=3, text="AIFF 歌手"))
a.tags.add(TPE2(encoding=3, text="AIFF 专辑歌手")); a.tags.add(TPOS(encoding=3, text="3"))
a.tags.add(TDRC(encoding=3, text="2011")); a.tags.add(TALB(encoding=3, text="AIFF 专辑"))
a.save(v2_version=4, **NO_PAD)

# 20. Frames lofty rejects (it then drops the whole tag): TIT2 declared UTF-8
# holding GBK, TPE1 in UTF-16 without a BOM; plus good frames and an ID3v1
# album. Written by hand: mutagen would fix the encodings.
def frame23(fid, payload):
    return fid + struct.pack(">I", len(payload)) + b"\0\0" + payload


def synchsafe(n):
    return bytes([(n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F])


body = b"".join([
    frame23(b"TIT2", b"\x03" + "东风笛".encode("gbk")),
    frame23(b"TPE1", b"\x01" + "林小舟".encode("utf-16-le")),
    frame23(b"TPE2", b"\x00" + "陈墨言".encode("gbk")),
    frame23(b"TPOS", b"\x00" + b"2/2"),
    frame23(b"TRCK", b"\x00" + b"9"),
    frame23(b"TYER", b"\x00" + b"2002"),
])
f = P("broken_frames.mp3")
with open(f, "wb") as out:
    out.write(b"ID3\x03\x00\x00" + synchsafe(len(body)) + body + open(P("base.mp3"), "rb").read())
id3v1(f, b"", b"", "雨后的城".encode("gbk"), 0)

shutil.rmtree(TMP)
print("ok")
