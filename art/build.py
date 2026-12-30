"""Builds the asset folders: python art/build.py --scene evening --view mid, or --all. --draft is 1280x720.

For each: renders with Blender, packs the files, draws the thumbnail, then rebuilds the picture from the files and compares.
The turntable has one view only. The wide evening room is approved, so it only gets its cutout and thumbnail unless
--replace-approved is given.
"""
import argparse
import os
import subprocess
import sys
from pathlib import Path

ART = Path(__file__).resolve().parent
ROOT = ART.parent
BLENDER = os.environ.get("BLENDER", "C:/Program Files/Blender Foundation/Blender 5.3/blender.exe")
VIEWS = {"evening": ("wide", "mid", "close"), "day": ("wide", "mid", "close"), "turntable": ("only",)}
APPROVED = ("evening", "wide")

parser = argparse.ArgumentParser()
parser.add_argument("--scene", choices=VIEWS)
parser.add_argument("--view", choices=("wide", "mid", "close"))
parser.add_argument("--all", action="store_true")
parser.add_argument("--draft", action="store_true")
parser.add_argument("--pack-only", action="store_true", help="reuse the last render of this size")
parser.add_argument("--cutout-only", action="store_true", help="renew only cutout.png and thumb.png")
parser.add_argument("--replace-approved", action="store_true")
parser.add_argument("--samples", type=int)
parser.add_argument("--threads", type=int, default=6)
parser.add_argument("--assets", type=Path, default=ROOT / "assets", help="another assets folder, for tests")
args = parser.parse_args()
if not args.all and not args.scene:
    parser.error("give --scene or --all")

height = 720 if args.draft else 1440
samples = args.samples or (48 if args.draft else 190)


def run(*command):
    # Rendering takes long and should not slow down whoever uses the PC
    subprocess.run([str(part) for part in command], check=True, creationflags=subprocess.BELOW_NORMAL_PRIORITY_CLASS)


def blender(script, *arguments):
    run(BLENDER, "-b", "--factory-startup", "--python-exit-code", "1", "-P", ART / script, "--", *arguments)


def build(scene, view):
    folder = args.assets / scene if scene == "turntable" else args.assets / scene / view
    render = ROOT / f"target/art/{scene}-{view}-{height}"
    keep = (scene, view) == APPROVED and not args.replace_approved
    parts = "cutout" if keep or args.cutout_only else "light,cutout"
    print(f"--- {scene} {view}: {parts}", flush=True)
    if not args.pack_only:
        blender("room/room.py", render, scene, view, height, samples, args.threads, parts)
    blender("pack.py", render, folder, parts)
    run(sys.executable, ART / "pictures.py", "thumb", folder)
    if parts != "cutout":
        run(sys.executable, ART / "check.py", folder, render)


for scene, views in VIEWS.items():
    if args.all or scene == args.scene:
        for view in views:
            if args.all or args.view in (None, view) or scene == "turntable":
                build(scene, view)
