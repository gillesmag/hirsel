#!/usr/bin/env python3
"""Stage the conformance package and generate the independent ffmpeg fixtures."""
import os
from pathlib import Path
import shlex
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import codec_vectors


def generate(fixtures):
    commands = fixtures.parent / "ffmpeg-commands.txt"

    def ffmpeg(*args):
        command = [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-filter_threads", "2",
            *map(str, args),
        ]
        with commands.open("a") as log:
            log.write(shlex.join(command) + "\n")
        subprocess.run(command, check=True)

    commands.write_text("")
    for name, encoder in (
        ("h264", ["-c:v", "libx264", "-preset", "ultrafast", "-crf", "20", "-sc_threshold", "0"]),
        ("av1", ["-c:v", "libaom-av1", "-cpu-used", "8", "-crf", "32", "-lag-in-frames", "0"]),
    ):
        short = fixtures / f"{name}-short.mp4"
        ffmpeg(
            "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=2:duration=3",
            "-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_trc", "bt709",
            "-color_primaries", "bt709", "-color_range", "tv", "-g", "2",
            "-threads", "2", *encoder, short,
        )
        large = fixtures / f"{name}.mp4"
        ffmpeg("-stream_loop", "-1", "-i", short, "-c", "copy", "-fs", "1000000000", large)
        if large.stat().st_size < 1_000_000_000:
            raise RuntimeError(f"{large} did not reach 1 GB")
        ffmpeg(
            "-ss", "1", "-threads", "2", "-i", large, "-frames:v", "1",
            "-vf", "scale=in_color_matrix=bt709:in_range=limited", "-pix_fmt", "rgba",
            "-f", "rawvideo", fixtures / f"{name}.rgba",
        )
    webm = fixtures / "av1.webm"
    ffmpeg("-i", fixtures / "av1-short.mp4", "-c", "copy", webm)


if __name__ == "__main__":
    work = Path(sys.argv[1]).resolve()
    vectors = Path(__file__).resolve().parent
    fixtures = codec_vectors.stage(os.environ.get("HIRSEL", "hirsel"), vectors, work)
    if "--stage-only" not in sys.argv[2:]:
        generate(fixtures)
