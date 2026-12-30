"""Run against the built Songwalker CLI with Python 3 and FFmpeg."""
import csv
import hashlib
import json
import math
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import wave
import zlib


def call(*args, expected=0):
    result = subprocess.run([str(arg) for arg in args], text=True, capture_output=True)
    assert result.returncode == expected, (args, result.stdout, result.stderr)
    return result.stdout


def write_wav(path, clipped=False):
    rate = 48_000
    with wave.open(str(path), "wb") as output:
        output.setparams((2, 2, rate, 0, "NONE", "not compressed"))
        frames = bytearray()
        for frame in range(rate * 2):
            a = math.sin(frame * math.tau * 440 / rate)
            b = math.sin(frame * math.tau * 466.16 / rate)
            left = min(1, max(-1, a * 1.4)) if clipped else (a + b) * 0.18
            frames.extend(struct.pack("<hh", round(left * 32767), round(a * 4000)))
        output.writeframes(frames)


def write_cover(path):
    def chunk(kind, content):
        return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", zlib.crc32(kind + content))
    header = struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)
    pixels = (b"\0" + bytes([50, 140, 110]) * 2) * 2
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                     + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def file_hash(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def ffmpeg(*args):
    return call("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", *args)


def latest(report):
    return {row["path"]: row for line in report.read_text().splitlines() if (row := json.loads(line))}


def main(work):
    root = work / "library"
    root.mkdir()
    source = root / "tones.wav"
    clipped = root / "flat-top.wav"
    mp3 = root / "reviewed.mp3"
    corrupt = root / "corrupt.mp3"
    cover = work / "cover.png"
    report = work / "qa.jsonl"
    summary = work / "qa.csv"
    approvals = work / "approved.txt"
    journal = work / "journal"
    write_wav(source)
    write_wav(clipped, clipped=True)
    write_cover(cover)
    corrupt.write_bytes(b"This is not MP3.")
    ffmpeg("-i", source, "-i", cover, "-map", "0:a", "-map", "1:v", "-c:a", "libmp3lame",
           "-c:v", "copy", "-disposition:v:0", "attached_pic", "-id3v2_version", "3",
           "-metadata", "title=Preserve me", "-metadata", "CT_TUNING_A4_HZ=437", mp3)
    duplicate = root / "unreviewed.mp3"
    shutil.copyfile(mp3, duplicate)
    for name, opts in {
        "mix.flac": [],
        "mix.ogg": ["-c:a", "vorbis", "-strict", "experimental"],
        "mix.m4a": ["-c:a", "aac"],
        "mix.aac": ["-c:a", "aac", "-f", "adts"],
    }.items():
        ffmpeg("-i", source, *opts, root / name)
    before_mtime = mp3.stat().st_mtime_ns
    baseline = {path.name: file_hash(path) for path in root.iterdir()}
    cli = [str(Path(sys.argv[1]).resolve()), "qa"]
    scope = ["--root", root]
    scan = [*cli, "scan", *scope, "--report", report, "--csv", summary, "--jobs", "3"]
    call(*scan)
    first_report = report.read_bytes()
    assert baseline == {path.name: file_hash(path) for path in root.iterdir()}
    rows = latest(report)
    assert set(rows) == set(baseline)
    assert set(key for key, item in rows.items() if item["error"]) == {"corrupt.mp3"}, rows
    assert any(f["kind"] == "clipping" and f["channel"] == 1 for f in rows[clipped.name]["analysis"]["findings"])
    assert any(f["kind"] == "audible_clash" for f in rows[source.name]["analysis"]["findings"])
    assert 0.0 < float(rows[source.name]["analysis"]["coverage"]["analyzed_seconds"]) == 2.0
    assert len(list(csv.DictReader(summary.open()))) == len(rows)
    with report.open("ab") as interrupted:
        interrupted.write(b'{"partial":')
    call(*scan)
    assert report.read_bytes().startswith(first_report)
    assert b'{"partial":' not in report.read_bytes()
    id_ = rows[mp3.name]["id"]
    approvals.write_text(id_ + "\n")
    apply = [*cli, "apply", *scope, "--report", report, "--approve", approvals, "--journal", journal]
    call(*apply)
    modified = file_hash(mp3)
    assert modified != baseline[mp3.name]
    assert mp3.stat().st_mtime_ns == before_mtime
    assert file_hash(duplicate) == baseline[duplicate.name]
    assert file_hash(journal / f"{id_}.mp3") == baseline[mp3.name]
    assert "Already tagged" in call(*apply)
    assert file_hash(mp3) == modified
    values = json.loads(call("ffprobe", "-v", "error", "-show_format", "-show_streams", "-of", "json", mp3))
    assert values["format"]["tags"]["title"] == "Preserve me"
    assert values["format"]["tags"]["CT_TUNING_A4_HZ"] == "437"
    assert "CT_QA_STATUS" in values["format"]["tags"]
    assert any(stream["disposition"]["attached_pic"] for stream in values["streams"])
    call(*scan)
    assert latest(report)[mp3.name]["payload"] == rows[mp3.name]["payload"]
    assert latest(report)[mp3.name]["analysis"] == rows[mp3.name]["analysis"]
    call(*cli, "restore", *scope, "--journal", journal, "--id", id_)
    assert file_hash(mp3) == baseline[mp3.name]
    approvals.write_text(rows[duplicate.name]["id"] + "\n")
    duplicate.write_bytes(baseline[duplicate.name].encode())
    call(*apply, expected=1)
    assert duplicate.read_bytes() == baseline[duplicate.name].encode()
    approvals.write_text(rows[source.name]["id"] + "\n")
    call(*apply, expected=1)
    assert file_hash(source) == baseline[source.name]
    print("Scanned six formats, recovered an interrupted report, reviewed MP3 tags, verified artwork and existing tags, and restored the original.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="songwalker-qa-") as path:
        main(Path(path))
