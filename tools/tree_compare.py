#!/usr/bin/env python3
"""Comparison sheets for the Spline Tree presets: silhouette vs reference photos + proportions.

  python tools/tree_compare.py --exe target/scratch/cmp.exe [--presets Oak,Pine] [--seed 1] [--out target/scratch/cmp]

Per preset: spec (SplineTree preset -> Remesh ~150k -> OutMesh obj) -> geode --build -> --headless --mesh-graph ->
side silhouette drawn from the OBJ (orthographic, x across, y up, ground = y 0) -> proportions measured as in
docs/tree-refs.md -> out/sheet_<preset>.png and out/overview.png.
"""
import argparse, json, os, shutil, subprocess, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ALL = ["Ash", "Aspen", "Oak", "Pine", "Willow", "Bush", "Cactus"]
# (first limb / H, crown width / H, trunk dbh / H) reference ranges from docs/tree-refs.md; None = not compared
REFS = {
    "Ash": [(0.31, 0.37), (0.58, 1.5), (0.03, 0.08)],
    "Aspen": [(0.2, 0.6), (0.5, 0.8), (0.03, 0.04)],
    "Oak": [(0.25, 0.37), (0.75, 1.16), (0.09, 0.12)],
    "Pine": [(0.3, 0.55), (0.69, 1.1), (0.03, 0.09)],
    "Willow": [(0.2, 0.36), (0.68, 1.2), (0.07, 0.09)],
    "Bush": [(0.0, 0.05), (1.5, 2.5), None],
    "Cactus": [(0.27, 0.49), (0.23, 0.47), (0.04, 0.10)],
}
NAMES = ["first limb / H", "crown width / H", "trunk dbh / H"]
PH = 480  # panel height of a sheet
FONT = next((f for f in ("C:/Windows/Fonts/arial.ttf", "DejaVuSans.ttf") if os.path.exists(f) or f == "DejaVuSans.ttf"), None)


def font(n):
    try:
        return ImageFont.truetype(FONT, n)
    except Exception:
        return ImageFont.load_default()


def run_tree(exe, preset, seed, d, reuse=False, triangles=150000, twig=None):
    os.makedirs(d, exist_ok=True)
    if reuse and os.path.exists(os.path.join(d, "tree.obj")):
        return os.path.join(d, "tree.obj")
    tree = {"preset": preset, "seed": seed, "fit": False}
    if twig is not None:
        tree["twig_radius"] = twig
    spec = {"nodes": {"tree": {"SplineTree": tree},
                      "remesh": {"Remesh": {"triangles": triangles}},
                      "out": {"OutMesh": {"folder": ".", "name": "tree", "centre": False}}},
            "edges": [["tree", "remesh", 0], ["remesh", "out", 0]]}
    json.dump(spec, open(os.path.join(d, "spec.json"), "w"))
    subprocess.run([exe, "--build", "spec.json", "tree.meshgraph"], cwd=d, check=True, capture_output=True)
    ron = os.path.join(os.environ.get("APPDATA", ""), "Geode", "data", "app.ron")
    bak = ron + ".cmpbak"
    have = os.path.exists(ron)
    if have:
        shutil.copy2(ron, bak)  # right before the run, restored right after
    try:
        subprocess.run([exe, "--headless", "--mesh-graph", "tree.meshgraph"], cwd=d, check=True, capture_output=True, timeout=600)
    finally:
        if have:
            shutil.copy2(bak, ron)
            os.remove(bak)
    return os.path.join(d, "tree.obj")


def silhouette(obj, scale_h=900):
    """Return (mask rows top->bottom, px per unit, row of ground y=0)."""
    v, f = [], []
    for l in open(obj):
        if l.startswith("v "):
            v.append(l.split()[1:4])
        elif l.startswith("f "):
            f.append([int(t.split("/")[0]) - 1 for t in l.split()[1:4]])
    v = np.array(v, float)
    f = np.array(f)
    top = v[:, 1].max()
    s = scale_h / top
    x0 = v[:, 0].min()
    w = int((v[:, 0].max() - x0) * s) + 21
    hgt = int((top - v[:, 1].min()) * s) + 11
    px = np.stack([(v[:, 0] - x0) * s + 10, (top - v[:, 1]) * s + 2], 1)
    im = Image.new("L", (w, hgt), 0)
    dr = ImageDraw.Draw(im)
    for t in f:
        dr.polygon([tuple(px[i]) for i in t], fill=255)
    return np.array(im) > 0, s, int(round(top * s + 2)), top


def measure(mask, ground):
    """first limb / H, crown width / H, dbh / H from the part above the ground row."""
    m = mask[: ground + 1]
    rows = np.where(m.any(1))[0]
    Hpx = ground - rows[0]
    cols = np.where(m.any(0))[0]
    crown = (cols[-1] - cols[0] + 1) / Hpx

    def runs(r):
        xs = np.where(m[r])[0]
        if not len(xs):
            return 0, 0, 0
        br = np.where(np.diff(xs) > 1)[0]
        parts = np.split(xs, br + 1)
        return xs[-1] - xs[0] + 1, max(len(p) for p in parts), len(parts)

    r10 = ground - int(0.1 * Hpx)
    ext, trunk, n = runs(r10)
    dbh = trunk / Hpx
    first = 0.0
    if n < 3:  # 3+ separate stems at 0.1 H = a bush, no trunk
        first = 1.0
        for r in range(r10, rows[0], -1):
            if runs(r)[0] > 1.5 * trunk:
                first = (ground - r) / Hpx
                break
    return [first, crown, dbh]


def flag(val, rng):
    if rng is None:
        return " "
    lo, hi = rng
    if lo <= val <= hi:
        return " "
    return "~" if lo * 0.8 <= val <= hi * 1.2 else "!"  # ~ within 20 percent, ! out


def refs_of(preset, n=3):
    d = os.path.join(ROOT, "docs", "tree-refs", preset)
    return sorted(os.path.join(d, f) for f in os.listdir(d) if f.lower().endswith((".jpg", ".png"))) [:n] if os.path.isdir(d) else []


def fit_h(im, h):
    return im.resize((max(1, int(im.width * h / im.height)), h), Image.LANCZOS)


def sil_img(mask, ground, h):
    im = Image.new("RGB", (mask.shape[1], mask.shape[0]), "white")
    im.paste((25, 25, 25), mask=Image.fromarray(mask.astype(np.uint8) * 255))
    ImageDraw.Draw(im).line([(0, ground), (im.width, ground)], fill=(200, 60, 60), width=2)
    return fit_h(im, h)


def sheet(preset, mask, ground, vals, out):
    parts = [sil_img(mask, ground, PH)] + [fit_h(Image.open(p).convert("RGB"), PH) for p in refs_of(preset)]
    W = sum(p.width for p in parts) + 10 * (len(parts) + 1)
    lines = [f"{preset}: measure | tree | reference range"]
    for nm, v, r in zip(NAMES, vals, REFS[preset]):
        lines.append(f"{flag(v, r)} {nm:16s} {v:5.2f} | " + (f"{r[0]:.2f} to {r[1]:.2f}" if r else "n/a"))
    f = font(18)
    sh = 26 * len(lines) + 14
    img = Image.new("RGB", (max(W, 520), PH + 20 + sh), "white")
    x = 10
    for p in parts:
        img.paste(p, (x, 10))
        x += p.width + 10
    d = ImageDraw.Draw(img)
    for i, l in enumerate(lines):
        d.text((10, PH + 24 + 26 * i), l, fill=(180, 0, 0) if l.startswith("!") else (0, 0, 0), font=f)
    img.save(out)


def one(args, preset):
    obj = run_tree(args.exe, preset, args.seed, os.path.join(args.out, "work", preset), args.reuse, args.triangles, args.twig)
    mask, s, ground, top = silhouette(obj)
    vals = measure(mask, ground)
    sheet(preset, mask, ground, vals, os.path.join(args.out, f"sheet_{preset}.png"))
    return preset, mask, ground, vals


def overview(rows, out):
    h = 150
    f = font(14)
    ims = []
    for p, mask, ground, vals in rows:
        parts = [sil_img(mask, ground, h)] + [fit_h(Image.open(q).convert("RGB"), h) for q in refs_of(p, 1)]
        txt = "  ".join(f"{flag(v, r)}{n.split()[0]} {v:.2f}" for n, v, r in zip(NAMES, vals, REFS[p]))
        ims.append((p, parts, txt))
    W = max(sum(q.width for q in parts) + 20 for _, parts, _ in ims) + 10
    img = Image.new("RGB", (max(W, 700), (h + 28) * len(ims) + 10), "white")
    d = ImageDraw.Draw(img)
    for i, (p, parts, txt) in enumerate(ims):
        y = 6 + i * (h + 28)
        x = 6
        for q in parts:
            img.paste(q, (x, y))
            x += q.width + 6
        d.text((6, y + h + 4), f"{p}: {txt}", fill=(0, 0, 0), font=f)
    img.save(out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", default=os.path.join(ROOT, "target", "release", "geode.exe"))
    ap.add_argument("--presets", default=",".join(ALL))
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--out", default=os.path.join(ROOT, "target", "scratch", "cmp"))
    ap.add_argument("--triangles", type=int, default=150000, help="Remesh triangle count (finer meshes keep thinner twigs)")
    ap.add_argument("--twig", type=float, help="SplineTree twig_radius (default: the node's)")
    ap.add_argument("--reuse", action="store_true", help="reuse OBJs from an earlier run in out/work")
    a = ap.parse_args()
    a.exe = os.path.abspath(a.exe)
    a.out = os.path.abspath(a.out)
    os.makedirs(a.out, exist_ok=True)
    rows = []
    for p in a.presets.split(","):  # sequential: each run is short, and app.ron is backed up per run
        rows.append(one(a, p))
        print(p, " ".join(f"{flag(v, r)}{n}={v:.2f}" for n, v, r in zip(NAMES, rows[-1][3], REFS[p])))
    overview(rows, os.path.join(a.out, "overview.png"))


if __name__ == "__main__":
    main()
