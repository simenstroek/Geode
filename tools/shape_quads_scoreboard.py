"""Scoreboard of the shape-patch quad spike (docs/shape-quads-plan.md).

    python tools/shape_quads_scoreboard.py OUTDIR [NAME ...] [--timeout SECONDS]

Builds the release tests once, runs `patch_layout_of_a_file` on each of the ten files and prints one table. OUTDIR gets
table.md, and per file NAME.log and pictures (NAME_q0/q1.png: quads, unfilled red; NAME_0/1.png: patches).
"""

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIBRARY = Path("H:/My Drive/NoiserLibrary/SDFs")  # read only
SIMPLE = ROOT / "tests" / "shape_quads"
FILES = {name: LIBRARY / f"{name}.sdf" for name in ["Vase02", "StoneLantern", "Rocket", "Bearing", "HexNutComplex", "Mushroom", "Arch"]}
FILES.update({name: SIMPLE / f"{name}.sdf" for name in ["box", "boxcyl", "blend"]})
TEST = "quadfield::tests::patch_layout_of_a_file"
HEAD = ["file", "filled", "quads", "open", "3+ edges", "flipped", "corner err", "bad %", "irregular", "dist mean", "dist max", "time s", "bend deg", "bent %", "tri %"]


def score(log):
    """The values of the last SCORE line, or None."""
    lines = [line for line in log.splitlines() if line.startswith("SCORE ")]
    return dict(word.split("=") for word in lines[-1].split()[1:]) if lines else None


assert score("noise\nSCORE filled=1 patches=2\n") == {"filled": "1", "patches": "2"} and score("panicked") is None


def row(name, values, seconds):
    v = values
    return [name, f"{v['filled']}/{v['patches']}", v["quads"], v["open"], v["multi"], v["flipped"], v["corner"], v["bad"],
            v["irregular"], v["dist_mean"], v["dist_max"], f"{seconds:.1f}",
            v.get("bend", ""), v.get("bent", ""), v.get("tris", "")]


def table(rows):
    cells = [HEAD, ["---"] * len(HEAD)] + [r + [""] * (len(HEAD) - len(r)) for r in rows]
    widths = [max(len(r[i]) for r in cells) for i in range(len(HEAD))]
    return "\n".join("| " + " | ".join(c.ljust(w) for c, w in zip(r, widths)) + " |" for r in cells)


def build():
    out = subprocess.run(["cargo", "test", "--release", "--no-run", "--message-format=json"], cwd=ROOT,
                         stdout=subprocess.PIPE, text=True, encoding="utf-8", timeout=1200, check=True).stdout
    for line in out.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message["profile"]["test"] and message.get("executable") and message["target"]["name"] == "geode":
            return message["executable"]
    sys.exit("no test executable in cargo's output")


def run(exe, name, path, out, limit):
    if not path.is_file():
        return [name, f"crash: no file {path}"]
    # The test's own defaults, whatever the shell has set.
    env = {k: v for k, v in os.environ.items() if not k.startswith("GEODE_") or k == "GEODE_LAYOUT_FILL"}
    env.update(GEODE_SDF=str(path), GEODE_QUAD_PNG=str(out / f"{name}_"))
    log = out / f"{name}.log"
    for old in out.glob(f"{name}_*.png"):
        old.unlink()
    start = time.time()
    with log.open("w", encoding="utf-8") as sink:
        try:
            # The test executable itself, not cargo, so that a timeout kills the process doing the work.
            code = subprocess.run([exe, TEST, "--exact", "--ignored", "--nocapture"], env=env, cwd=ROOT, stdout=sink,
                                  stderr=subprocess.STDOUT, timeout=limit).returncode
        except subprocess.TimeoutExpired:
            return [name, f"timeout after {limit} s"]
    seconds = time.time() - start
    text = log.read_text(encoding="utf-8", errors="replace")
    values = score(text)
    if code != 0 or values is None:
        lines = text.splitlines()
        at = next((i for i, line in enumerate(lines) if "panicked at" in line), None)
        reason = " ".join(lines[at:at + 2]) if at is not None else (lines[-1] if lines else "no output")
        return [name, f"crash ({code}): {reason[:120]}".replace("|", "/")]
    return row(name, values, seconds)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("outdir", type=Path)
    parser.add_argument("names", nargs="*", help="a subset of: " + " ".join(FILES))
    parser.add_argument("--timeout", type=int, default=280, help="seconds per file")
    args = parser.parse_args()
    unknown = [n for n in args.names if n not in FILES]
    if unknown:
        parser.error(f"unknown file names {unknown}")
    out = args.outdir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    exe = build()
    rows = []
    for name in args.names or FILES:
        rows.append(run(exe, name, FILES[name], out, args.timeout))
        print(" ".join(rows[-1]), file=sys.stderr, flush=True)
    text = table(rows)
    (out / "table.md").write_text(text + "\n", encoding="utf-8")
    print(text)


if __name__ == "__main__":
    main()
