"""Tile Garden levels for the Rust test `fill_game_levels` (src/quadfield/fill_tests.rs), and the table it ends with.

  python game_levels.py export <dir>   one <id>.level file per level without a hole: the flattened border, its corners
  python game_levels.py score  <dir>   reads the <id>.fill files the test wrote, lifts them onto the level, settles them with
                                       the game's own relax (node, E:/_TileGarden/www/geom.js), scores them with the game's
                                       formula and sets them beside the best player layout (data/solves)

Reads E:/_TileGarden only (TG env overrides); writes nothing there. The flattening and the game's formulas are those of
tools/compare_geode.py and tools/solve_sheet.py, imported from there.

.level format: `id`, `par`, `curved` (0/1), `n` (border points), then n lines `x y class forced` in loop order: x y the
flattened border point (area-preserving conformal map), class the game's turn class (1 convex corner, -1 reflex, 0 straight; a
turn over 50 degrees in the view plane), forced 1 where a corner was added because the level has fewer than 3.
.fill format: `b i0 i1 ...` (the loop index of each border point id, in id order), `v x y` per point (border points first, in
id order), `f a b c d` per quad.
"""
import json
import subprocess
import sys
from collections import Counter, defaultdict, deque
from pathlib import Path

import numpy as np

TG = Path(__import__("os").environ.get("TG", "E:/_TileGarden"))
sys.path.insert(0, str(TG / "tools"))
from compare_geode import flatten  # noqa: E402
from solve_sheet import latest, odd_points, squareness, view  # noqa: E402


def carry(p, src, dst, tris):
    """Point p on the triangles `src` (2D or 3D) to the same place on `dst`: the triangle whose clipped barycentric point is
    nearest."""
    a, b, c = (src[tris[:, k]] for k in range(3))
    m0, m1 = b - a, c - a
    q = p - a
    if src.shape[1] == 2:
        det = m0[:, 0] * m1[:, 1] - m0[:, 1] * m1[:, 0]
        det = np.where(np.abs(det) < 1e-18, 1e-18, det)
        s = (q[:, 0] * m1[:, 1] - q[:, 1] * m1[:, 0]) / det
        u = (m0[:, 0] * q[:, 1] - m0[:, 1] * q[:, 0]) / det
    else:
        d00, d01, d11 = (m0 * m0).sum(1), (m0 * m1).sum(1), (m1 * m1).sum(1)
        d20, d21 = (q * m0).sum(1), (q * m1).sum(1)
        det = d00 * d11 - d01 * d01
        det = np.where(np.abs(det) < 1e-18, 1e-18, det)
        s = (d11 * d20 - d01 * d21) / det
        u = (d00 * d21 - d01 * d20) / det
    w = np.clip(np.stack([1 - s - u, s, u], 1), 0, None)
    w /= w.sum(1, keepdims=True)
    miss = np.linalg.norm((w[:, :, None] * np.stack([src[tris[:, k]] for k in range(3)], 1)).sum(1) - p, axis=1)
    best = np.argmin(miss)
    return (w[best][:, None] * dst[tris[best]]).sum(0)


def turn_classes(flat, loop):
    """The game's class of each loop point (odd_points): +1 convex corner, -1 reflex, 0 straight, turn threshold 50 degrees."""
    out = {}
    for k, i in enumerate(loop):
        a, b, c = (flat[loop[(k + d) % len(loop)]] for d in (-1, 0, 1))
        u, w = b - a, c - b
        turn = np.degrees(np.arctan2(u[0] * w[1] - u[1] * w[0], u.dot(w)))
        out[i] = 1 if turn > 50 else -1 if turn < -50 else 0
    return out


def force_corners(cls, loop, flat=None):
    """Fewer than 3 corners (a round level): add corners until there are 4. With no corner at all (and `flat`, the flat border
    points by vertex id) they go where the players put them, on the diagonals of the principal-axis box (night-1209 phase 5:
    starting at loop point 0 gave grids turned 45 degrees to the shape, gap +29 on capsule, 0 with the diagonals); otherwise
    at the middle of the longest runs. Returns the forced flags by loop position."""
    n = len(loop)
    corners = [k for k, i in enumerate(loop) if cls[i] != 0]
    forced = [0] * n
    if len(corners) >= 3:
        return forced
    if not corners and flat is not None:
        q = np.array([flat[i] for i in loop])
        q = q - q.mean(0)
        r = q @ np.linalg.eigh(q.T @ q)[1][:, ::-1]
        t = np.arctan2(np.abs(r[:, 1]).max(), np.abs(r[:, 0]).max())
        angle = np.arctan2(r[:, 1], r[:, 0])
        for goal in (t, np.pi - t, np.pi + t, -t):
            forced[int(np.argmin(np.abs(np.angle(np.exp(1j * (angle - goal))))))] = 1
        return forced
    if not corners:
        corners = [0]
        forced[0] = 1
    while len(corners) < 4:
        gaps = sorted(corners)
        runs = [((gaps[(j + 1) % len(gaps)] - gaps[j]) % n or n, gaps[j]) for j in range(len(gaps))]
        length, start = max(runs)
        k = (start + length // 2) % n
        corners.append(k)
        forced[k] = 1
    return forced


def levels():
    index = json.loads((TG / "www/puzzles/index.json").read_text(encoding="utf-8"))
    for entry in index:
        file = TG / "www/puzzles" / entry["file"]
        puzzle = json.loads(file.read_text(encoding="utf-8"))
        if len(puzzle["loops"]) == 1:
            yield file, puzzle


def export(out):
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("*.level"):
        old.unlink()
    for file, puzzle in levels():
        v, tris, pins = np.array(puzzle["verts"]), np.array(puzzle["tris"]), np.array(puzzle["pins"])
        uv = flatten(v, tris)
        flat = np.array([carry(p, v, uv, tris) for p in pins])
        loop = puzzle["loops"][0]
        basis = view(puzzle)
        cls = turn_classes(pins @ basis.T, loop)
        forced = force_corners(cls, loop, flat)
        sv = np.linalg.svd(v - v.mean(0), compute_uv=False)
        curved = int(sv[-1] / sv[0] > 0.03)
        lines = [puzzle["id"], str(puzzle["par"]), str(curved), str(len(loop))]
        lines += [f"{flat[i][0]!r} {flat[i][1]!r} {cls[i]} {forced[k]}" for k, i in enumerate(loop)]
        (out / f"{puzzle['id']}.level").write_text("\n".join(lines) + "\n")
    print(f"exported {len(list(out.glob('*.level')))} levels to {out}")


def read_fill(path):
    border, points, faces = [], [], []
    for line in path.read_text().splitlines():
        w = line.split()
        if w[0] == "b":
            border = [int(x) for x in w[1:]]
        elif w[0] == "v":
            points.append([float(w[1]), float(w[2])])
        elif w[0] == "f":
            faces.append([int(x) for x in w[1:]])
    return border, np.array(points), faces


def analyse(points, quads, n_pins, cls):
    """Irregular points by valence and the knot, as tools in the lessons analysis (docs/filler-lessons.md) count them."""
    cnt = Counter(i for q in quads for i in q)
    usual = {i: {1: 1, -1: 3, 0: 2}[cls.get(i, 0)] for i in range(n_pins)}
    adj = defaultdict(set)
    for q in quads:
        for k in range(4):
            a, b = q[k], q[(k + 1) % 4]
            adj[a].add(b)
            adj[b].add(a)
    irr_int = {i: n for i, n in cnt.items() if i >= n_pins and n != 4}
    irr_bd = [i for i in range(n_pins) if cnt.get(i, 0) != usual[i]]
    allirr = set(irr_int) | set(irr_bd)
    knot = 0
    for i in allirr:
        d, dq = {i: 0}, deque([i])
        while dq:
            x = dq.popleft()
            if d[x] >= 2:
                continue
            for y in adj[x]:
                if y not in d:
                    d[y] = d[x] + 1
                    dq.append(y)
        knot = max(knot, sum(1 for y in d if y in allirr))
    pts = np.array(points, float)

    def size(q):
        p = pts[q]
        return np.sqrt(0.5 * (np.linalg.norm(np.cross(p[1] - p[0], p[2] - p[0])) + np.linalg.norm(np.cross(p[2] - p[0], p[3] - p[0]))))

    sz = [size(q) for q in quads]
    shared = defaultdict(list)
    for k, q in enumerate(quads):
        for a in range(4):
            shared[frozenset((q[a], q[(a + 1) % 4]))].append(k)
    ratios = [max(sz[a], sz[b]) / min(sz[a], sz[b]) for v in shared.values() if len(v) == 2 for a, b in [v]]
    return dict(irr=len(irr_int) + len(irr_bd), interior=len(irr_int), border=len(irr_bd), threes=sum(1 for n in irr_int.values() if n == 3),
                fives=sum(1 for n in irr_int.values() if n == 5), knot=knot, p90=float(np.percentile(ratios, 90)) if ratios else 1.0)


def game_score(par, points, quads):
    if not quads:  # a fill with no quads (the filler gave up) scores 0 instead of crashing the whole run
        return 0.0, 0.0
    mean = np.mean([squareness(np.array(points)[q]) for q in quads])
    return 100 * mean * min(1, par / len(quads)) ** 0.3, mean


def score(out):
    attempts = latest([json.loads(f.read_text(encoding="utf-8")) for f in (TG / "data/solves").glob("*.json")])
    jobs, info = [], {}
    for file, puzzle in levels():
        path = out / f"{puzzle['id']}.fill"
        if not path.exists():
            continue
        v, tris, pins = np.array(puzzle["verts"]), np.array(puzzle["tris"]), np.array(puzzle["pins"])
        uv = flatten(v, tris)
        n, loop = len(pins), puzzle["loops"][0]
        border, flat_points, faces = read_fill(path)
        ids = [loop[k] for k in border] + list(range(n, len(flat_points)))
        points = [None] * len(flat_points)
        for i in range(n):
            points[loop[border[i]]] = pins[loop[border[i]]].tolist()
        for i in range(n, len(flat_points)):
            points[i] = carry(flat_points[i], uv, v, tris).tolist()
        quads = [[ids[i] for i in f] for f in faces]
        jobs.append({"file": str(file), "points": points, "quads": quads})
        info[puzzle["id"]] = (puzzle, pins)
    done = subprocess.run(["node", str(TG / "tools/relax.mjs")], input=json.dumps(jobs), capture_output=True, text=True, check=True)
    rows = []
    for job in json.loads(done.stdout):
        pid = Path(job["file"]).stem
        puzzle, pins = info[pid]
        basis = view(puzzle)
        n, loop = len(pins), puzzle["loops"][0]
        cls = turn_classes(pins @ basis.T, loop)
        corners = sum(1 for c in cls.values() if c)
        klass = "round" if corners <= 2 else "7+" if corners >= 7 else str(corners)
        s, _ = game_score(puzzle["par"], job["points"], job["quads"])
        mine = [a for a in attempts if a["puzzle"] == pid and a["completed"] and all(len(q) == 4 for q in a["quads"])]
        row = dict(id=pid, name=puzzle["name"], corners=corners, klass=klass, par=puzzle["par"], quads=len(job["quads"]), score=s,
                   geode=analyse(job["points"], job["quads"], n, cls), bad=pid.startswith("bad_"))
        if mine:
            best = max(mine, key=lambda a: game_score(puzzle["par"], a["points"], a["quads"])[0])
            row["human"] = dict(score=game_score(puzzle["par"], best["points"], best["quads"])[0], quads=len(best["quads"]),
                                **analyse(best["points"], best["quads"], n, cls))
            row["gap"] = row["human"]["score"] - s
        rows.append(row)
    json.dump(rows, open(out / "game_table.json", "w"), indent=1, default=float)
    print(f"{'level':26s} {'cls':>5s} {'quads':>5s} {'par':>3s} | {'geode':>5s} {'irr':>3s} {'int':>3s} {'knot':>4s} | {'human':>5s} {'irr':>3s} {'int':>3s} {'knot':>4s} | gap")
    ranked = sorted(rows, key=lambda r: -r.get("gap", -99))
    for r in ranked:
        h = r.get("human")
        g = r["geode"]
        print(f"{r['id'][:26]:26s} {r['klass']:>5s} {r['quads']:5d} {r['par']:3d} | {r['score']:5.1f} {g['irr']:3d} {g['interior']:3d} {g['knot']:4d} | " + (f"{h['score']:5.1f} {h['irr']:3d} {h['interior']:3d} {h['knot']:4d} | {r['gap']:+5.1f}" if h else "    - (no completed solve)"))
    print("\n10 worst levels for the filler (largest gap), round levels left out (their corners are forced, not faithful):")
    for r in [r for r in ranked if r["klass"] != "round" and "human" in r][:10]:
        print(f"  {r['id']:28s} {r['klass']:>3s} corners  Geode {r['score']:5.1f} ({r['geode']['irr']} irr, knot {r['geode']['knot']}, {r['quads']}q)  human {r['human']['score']:5.1f} ({r['human']['irr']} irr, knot {r['human']['knot']}, {r['human']['quads']}q)  gap {r['gap']:+.1f}")
    print("worst round levels (corners forced by force_corners, NOT faithful: Geode absorbs such patches into a neighbour):")
    for r in [r for r in ranked if r["klass"] == "round" and "human" in r][:4]:
        print(f"  {r['id']:28s} Geode {r['score']:5.1f} human {r['human']['score']:5.1f} gap {r['gap']:+.1f}")
    print("\nBy corner class (levels with a completed player solve; gap = best human minus Geode filler):")
    print(f"{'class':>6s} {'n':>3s} {'median gap':>10s} {'mean gap':>8s} {'gap>5':>7s} {'gap>10':>7s} | irr Geode / human | knot Geode / human | Geode score / human score (medians)")
    for k in ["3", "4", "5", "6", "7+", "5+", "round", "all"]:
        sub = [r for r in rows if "human" in r and (k == "all" or r["klass"] == k or (k == "5+" and r["klass"] in ("5", "6", "7+")))]
        if not sub:
            continue
        gaps = np.array([r["gap"] for r in sub])
        m = lambda f: np.mean([f(r) for r in sub])
        print(f"{k:>6s} {len(sub):3d} {np.median(gaps):10.1f} {gaps.mean():8.1f} {100 * (gaps > 5).mean():6.0f}% {100 * (gaps > 10).mean():6.0f}% | {m(lambda r: r['geode']['irr']):5.2f} / {m(lambda r: r['human']['irr']):5.2f}"
              f"      | {m(lambda r: r['geode']['knot']):5.2f} / {m(lambda r: r['human']['knot']):5.2f}       | {np.median([r['score'] for r in sub]):5.1f} / {np.median([r['human']['score'] for r in sub]):5.1f}")
    for label, pick in (("basic and chapter levels", lambda r: not r["bad"]), ("bad_* levels", lambda r: r["bad"])):
        sub = [r for r in rows if "human" in r and pick(r)]
        if sub:
            gaps = np.array([r["gap"] for r in sub])
            print(f"{label}: n={len(sub)} median gap {np.median(gaps):.1f}, gap>5 {100 * (gaps > 5).mean():.0f}%, irr Geode {np.mean([r['geode']['irr'] for r in sub]):.2f} / human {np.mean([r['human']['irr'] for r in sub]):.2f}")
    print(f"levels filled: {len(rows)}; without a completed player solve: {sum(1 for r in rows if 'human' not in r)}")


if __name__ == "__main__":
    command, folder = sys.argv[1], Path(sys.argv[2])
    {"export": export, "score": score}[command](folder)
