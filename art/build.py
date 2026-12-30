"""Builds assets/evening/wide: python art/build.py [--draft] [--pack-only] [--samples N] [--threads N]

Renders with Blender, packs the files, then rebuilds the picture from them and compares. --draft is 1280x720.
"""
import argparse
import os
import subprocess
import sys
from pathlib import Path

ART = Path(__file__).resolve().parent
ROOT = ART.parent
BLENDER = os.environ.get("BLENDER", "C:/Program Files/Blender Foundation/Blender 5.3/blender.exe")

parser = argparse.ArgumentParser()
parser.add_argument("--draft", action="store_true")
parser.add_argument("--pack-only", action="store_true", help="reuse the last render of this size")
parser.add_argument("--samples", type=int)
parser.add_argument("--threads", type=int, default=8)
parser.add_argument("--out", type=Path, default=ROOT / "assets/evening/wide")
args = parser.parse_args()

height = 720 if args.draft else 1440
samples = args.samples or (48 if args.draft else 256)
render = ROOT / f"target/art/evening-{height}"


def blender(script, *arguments):
    subprocess.run([BLENDER, "-b", "--factory-startup", "--python-exit-code", "1", "-P", ART / script, "--",
                    *map(str, arguments)], check=True)


if not args.pack_only:
    blender("room/room.py", render, height, samples, args.threads)
blender("pack.py", render, args.out)
subprocess.run([sys.executable, ART / "check.py", args.out, render / "full.png", render], check=True)
