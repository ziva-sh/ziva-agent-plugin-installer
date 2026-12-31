"""Capture debug-only native UI fixtures; never run an installation."""

import argparse
import json
import os
from pathlib import Path
import struct
import subprocess
import sys


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path, help="Built debug installer executable")
    parser.add_argument("--list", action="store_true", help="List scenes reported by the executable")
    parser.add_argument("--scenes", default="all", help="Comma-separated scenes, or all")
    parser.add_argument("--sizes", default="400x400,400x720,680x720,960x540", help="Logical window sizes")
    parser.add_argument("--scales", default="1,1.25,2", help="Comma-separated UI scale factors")
    parser.add_argument("--output", type=Path, default=Path(".cache/installer-ui-matrix"))
    return parser, parser.parse_args()


def discover_scenes(parser, binary, env):
    try:
        listing = subprocess.run([str(binary)], env={**env, "ZIVA_SHOT_LIST": "1"},
                                 capture_output=True, text=True, timeout=30, check=True)
    except (OSError, subprocess.TimeoutExpired, subprocess.CalledProcessError) as error:
        parser.error(f"Scene discovery failed; use a debug installer build: {error}")
    scenes = listing.stdout.splitlines()
    if not scenes or "filled" not in scenes:
        parser.error("Use a debug installer build with scene discovery support")
    return scenes


def select_scenes(parser, requested, scenes):
    selected = [scene for scene in scenes if scene != "unity-recents-open"] if requested == "all" else requested.split(",")
    if set(selected) - set(scenes):
        parser.error("Unknown scenes: " + ", ".join(sorted(set(selected) - set(scenes))))
    return selected


def parse_matrix(parser, sizes_arg, scales_arg):
    try:
        sizes = [tuple(map(int, size.split("x"))) for size in sizes_arg.split(",")]
        scales = [float(scale) for scale in scales_arg.split(",")]
        if any(len(size) != 2 or min(size) < 400 or max(size) > 4096 for size in sizes):
            raise ValueError("Dimensions must be between 400 and 4096 points")
        if any(not 1 <= scale <= 2 for scale in scales):
            raise ValueError("Scale must be between 1 and 2")
    except ValueError as error:
        parser.error(str(error))
    return sizes, scales


def capture_scene(binary, env, output, directory, scene, width, height, scale):
    shot = directory / f"{scene}.png"
    shot.unlink(missing_ok=True)
    fixture = {**env, "ZIVA_SHOT_DIR": str(directory), "ZIVA_SHOT_SCENE": scene,
               "ZIVA_SHOT_WIDTH": str(width), "ZIVA_SHOT_HEIGHT": str(height),
               "ZIVA_SHOT_SCALE": str(scale)}
    result = {"scene": scene, "size": [width, height], "scale": scale,
              "image": str(shot.relative_to(output)), "fixture": True}
    try:
        run = subprocess.run([str(binary)], env=fixture, capture_output=True,
                             text=True, encoding="utf-8", errors="replace", timeout=30)
        header = shot.read_bytes()[:24] if shot.is_file() else b""
        result["passed"] = run.returncode == 0 and header.startswith(b"\x89PNG\r\n\x1a\n") and len(header) == 24
        result["exit_code"] = run.returncode
        if result["passed"]:
            result["pixels"] = list(struct.unpack(">II", header[16:24]))
        else:
            result["error"] = run.stderr[-2000:]
    except (OSError, subprocess.TimeoutExpired) as error:
        result.update(passed=False, error=str(error))
    return result


def main():
    parser, args = parse_args()
    binary = args.binary.resolve(strict=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("ZIVA_SHOT_")}
    scenes = discover_scenes(parser, binary, env)
    if args.list:
        print("\n".join(scenes))
        return 0
    selected = select_scenes(parser, args.scenes, scenes)
    sizes, scales = parse_matrix(parser, args.sizes, args.scales)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    results = []
    for width, height in sizes:
        for scale in scales:
            directory = output / f"{width}x{height}@{scale:g}"
            directory.mkdir(exist_ok=True)
            for scene in selected:
                result = capture_scene(binary, env, output, directory, scene, width, height, scale)
                results.append(result)
                print(f"{'OK' if result['passed'] else 'FAIL'} {directory.name}/{scene}", flush=True)
                (output / "manifest.json").write_text(json.dumps(results, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"Captured {sum(row['passed'] for row in results)}/{len(results)} fixtures to {output}")
    print("Capture success proves rendering completed, not layout correctness or real worker behavior. Inspect the images.")
    return int(any(not row["passed"] for row in results))


if __name__ == "__main__":
    sys.exit(main())
