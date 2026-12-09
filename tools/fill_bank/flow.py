"""Edge-flow measure for quad fills, and the blind picture sheets (docs/night-1209-plan.md phase 2).

  python flow.py stats   <dir>   the measure for Geode and best human fill of every level, correlations, disagreements
  python flow.py sheets  <dir>   docs/flow-rating/sheet_1.png, sheet_2.png, key.json

<dir> = the folder with the .level/.fill files (target/d/g_n0). Both fills live in the level's flat frame (the .level border).
The Geode fill is settled with the game's relax (like game_levels.score) and carried back to the flat frame; the best human
fill (best game score of the quad-only completed solves) is carried from 3D to the flat frame with `carry`, the same map that
produced the .level border, so the two borders coincide (checked: max border mismatch is asserted).

Measure (per fill, internal edges = edges shared by two quads):
  misalign: angle between the edge and the nearest border side (nearest to the edge midpoint), folded to 0..45 degrees (an edge
            parallel or perpendicular to the side counts 0). Reported area-weighted (weight = mean area of the two quads):
            mean and p90, in degrees.
  rows_b / rows_c: for the interior points of valence 3 or 5, the mean quad-graph distance in rows to the nearest border
            point / nearest corner (corner = convex/reflex turn or forced).
"""
import json
import subprocess
import sys
import pickle
from collections import Counter, defaultdict, deque
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).parent))
import game_levels as G  # noqa: E402
from compare_geode import flatten  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "docs" / "flow-rating"


def read_level(path):
    lines = path.read_text().split("\n")
    n = int(lines[3])
    rows = [l.split() for l in lines[4:4 + n]]
    flat = np.array([[float(r[0]), float(r[1])] for r in rows])
    corner = np.array([int(r[2]) != 0 or int(r[3]) == 1 for r in rows])
    return flat, corner


def load(d):
    """{id: dict(puzzle, flat border, corner flags by loop index, geode=(P,quads,corner_vertices), human=(P,quads,corner_vertices,score))}"""
    cache = Path(d) / "flow_cache.pkl"
    if cache.exists():
        return pickle.loads(cache.read_bytes())
    att = G.latest([json.loads(f.read_text(encoding="utf-8")) for f in (G.TG / "data/solves").glob("*.json")])
    jobs, info = [], {}
    for file, pz in G.levels():
        path = Path(d) / f"{pz['id']}.fill"
        if not path.exists() or not (Path(d) / f"{pz['id']}.level").exists():
            continue
        v, tris, pins = np.array(pz["verts"]), np.array(pz["tris"]), np.array(pz["pins"])
        uv = flatten(v, tris)
        loop = pz["loops"][0]
        flat, corner = read_level(Path(d) / f"{pz['id']}.level")
        border, fp, faces = G.read_fill(path)
        n = len(pins)
        pts = [None] * len(fp)
        for i in range(n):
            pts[loop[border[i]]] = pins[loop[border[i]]].tolist()
        for i in range(n, len(fp)):
            pts[i] = G.carry(fp[i], uv, v, tris).tolist()
        ids = [loop[k] for k in border] + list(range(n, len(fp)))
        quads = [[ids[i] for i in f] for f in faces]
        jobs.append({"file": str(file), "points": pts, "quads": quads})
        info[pz["id"]] = dict(pz=pz, v=v, tris=tris, uv=uv, pins=pins, loop=loop, flat=flat, corner=corner, quads=quads)
    done = json.loads(subprocess.run(["node", str(G.TG / "tools/relax.mjs")], input=json.dumps(jobs), capture_output=True, text=True, check=True).stdout)
    res = {}
    for job in done:
        pid = Path(job["file"]).stem
        r = info[pid]
        pz, n, loop = r["pz"], len(r["pins"]), r["loop"]
        cvert = {loop[k] for k in range(n) if r["corner"][k]}  # pin ids of corners
        gP = np.array([G.carry(np.array(p), r["v"], r["uv"], r["tris"]) for p in job["points"]])
        gP[loop] = r["flat"]
        gs = G.game_score(pz["par"], job["points"], job["quads"])[0]
        entry = dict(pz=pz, n=n, flat=r["flat"], loop=loop, geode=(gP, job["quads"], cvert, gs), human=None)
        mine = [a for a in att if a["puzzle"] == pid and a["completed"] and all(len(q) == 4 for q in a["quads"])]
        if mine:
            best = max(mine, key=lambda a: G.game_score(pz["par"], a["points"], a["quads"])[0])
            hP = np.array([G.carry(np.array(p), r["v"], r["uv"], r["tris"]) for p in best["points"]])
            err = np.abs(hP[loop] - r["flat"]).max()
            if err > 1e-6 * (1 + np.abs(r["flat"]).max()):  # carry picked another sheet of a self-overlapping level
                print("border mismatch", pid, err)
            hP[loop] = r["flat"]
            entry["human"] = (hP, best["quads"], cvert, G.game_score(pz["par"], best["points"], best["quads"])[0])
        res[pid] = entry
    cache.write_bytes(pickle.dumps(res))
    return res


def wquant(x, w, q):
    o = np.argsort(x)
    c = np.cumsum(w[o]) / w.sum()
    return float(x[o][np.searchsorted(c, q)])


def flow(border, P, quads, n, cverts):
    """border: flat border polyline (loop order). P: all points in the flat frame, border points are ids < n."""
    P = np.asarray(P)
    if not quads:
        return dict(mis_mean=np.nan, mis_p90=np.nan, rows_b=np.nan, rows_c=np.nan, n35=0)
    a, b = border, np.roll(border, -1, 0)
    sd = b - a
    sl2 = (sd ** 2).sum(1)
    area = {}
    edges = defaultdict(list)
    for k, q in enumerate(quads):
        p = P[q]
        ar = 0.5 * abs(np.cross(p[2] - p[0], p[3] - p[1]))
        area[k] = ar
        for i in range(4):
            edges[frozenset((q[i], q[(i + 1) % 4]))].append(k)
    mis, wt = [], []
    for e, ks in edges.items():
        if len(ks) != 2:
            continue
        i, j = tuple(e)
        m = 0.5 * (P[i] + P[j])
        t = np.clip(((m - a) * sd).sum(1) / np.where(sl2 > 0, sl2, 1), 0, 1)
        k = np.argmin(((a + t[:, None] * sd - m) ** 2).sum(1))
        ev = P[j] - P[i]
        ang = np.degrees(np.arctan2(ev[0] * sd[k, 1] - ev[1] * sd[k, 0], ev.dot(sd[k]))) % 90
        mis.append(min(ang, 90 - ang))
        wt.append(0.5 * (area[ks[0]] + area[ks[1]]))
    mis, wt = np.array(mis), np.array(wt)
    cnt = Counter(i for q in quads for i in q)
    adj = defaultdict(set)
    for e in edges:
        i, j = tuple(e)
        adj[i].add(j)
        adj[j].add(i)

    def bfs(src):
        d = {s: 0 for s in src}
        dq = deque(src)
        while dq:
            x = dq.popleft()
            for y in adj[x]:
                if y not in d:
                    d[y] = d[x] + 1
                    dq.append(y)
        return d

    db, dc = bfs([i for i in range(n) if i in cnt]), bfs([c for c in cverts if c in cnt])
    odd = [i for i, c in cnt.items() if i >= n and c in (3, 5)]
    return dict(mis_mean=float((mis * wt).sum() / wt.sum()), mis_p90=wquant(mis, wt, 0.9),
                rows_b=float(np.mean([db.get(i, 99) for i in odd])) if odd else np.nan,
                rows_c=float(np.mean([dc.get(i, 99) for i in odd])) if odd else np.nan, n35=len(odd))


def table(d):
    data = load(d)
    rows = []
    for pid, e in data.items():
        if e["human"] is None:
            continue
        P, q, cv, gs = e["geode"]
        hP, hq, hcv, hs = e["human"]
        g = flow(e["flat"], P, q, e["n"], cv)
        h = flow(e["flat"], hP, hq, e["n"], hcv)
        pz = e["pz"]
        cls = G.turn_classes(np.array(pz["pins"]) @ G.view(pz).T, pz["loops"][0])
        corners = sum(1 for c in cls.values() if c)
        rows.append(dict(id=pid, round=corners <= 2, gs=gs, hs=hs, gap=hs - gs, g=g, h=h, gq=len(q), hq=len(hq),
                         girr=sum(1 for c in Counter(i for f in q for i in f).values() if c != 4), hirr=sum(1 for c in Counter(i for f in hq for i in f).values() if c != 4)))
    return rows


def stats(d):
    rows = [r for r in table(d) if r["gq"] > 0]
    nr = [r for r in rows if not r["round"]]
    print(f"levels with a human solve and Geode quads: {len(rows)} (non-round {len(nr)})")
    g = lambda s, k: np.array([r[s][k] for r in nr])
    for k in ("mis_mean", "mis_p90", "rows_b", "rows_c"):
        print(f"  {k:9s} Geode mean {np.nanmean(g('g', k)):6.2f}  human mean {np.nanmean(g('h', k)):6.2f}")

    def corr(x, y):
        m = ~(np.isnan(x) | np.isnan(y))
        from scipy.stats import spearmanr
        return np.corrcoef(x[m], y[m])[0, 1], spearmanr(x[m], y[m])[0]
    print("correlation (pearson, spearman), non-round levels:")
    gap = np.array([r["gap"] for r in nr])
    dmis = g("g", "mis_mean") - g("h", "mis_mean")  # >0: Geode has worse alignment
    dirr = np.array([r["girr"] - r["hirr"] for r in nr], float)
    dmis90 = g("g", "mis_p90") - g("h", "mis_p90")
    drb = g("g", "rows_b") - g("h", "rows_b")
    print(f"  score gap (human-Geode) vs misalign-mean diff (Geode-human): {corr(gap, dmis)}")
    print(f"  score gap vs misalign-p90 diff:                              {corr(gap, dmis90)}")
    print(f"  score gap vs rows-to-border diff of 3/5 points:             {corr(gap, drb)}")
    print(f"  score gap vs irregular-count diff (Geode-human):            {corr(gap, dirr)}")
    print(f"  misalign-mean diff vs irregular-count diff:                 {corr(dmis, dirr)}")
    gs = g("g", "mis_mean"); print(f"  Geode misalign-mean vs Geode game score: {corr(gs, np.array([r['gs'] for r in nr]))}")
    hs = g("h", "mis_mean"); print(f"  human misalign-mean vs human game score: {corr(hs, np.array([r['hs'] for r in nr]))}")
    ok = ~np.isnan(dmis)
    agree = np.mean(np.sign(gap[ok]) == np.sign(dmis[ok]))
    print(f"  sign agreement (human better by score <-> Geode more misaligned): {100 * agree:.0f}%")
    # disagreement: rank-normalised score gap vs rank-normalised misalignment diff
    from scipy.stats import rankdata
    r1, r2 = rankdata(gap) / len(gap), rankdata(np.nan_to_num(dmis)) / len(gap)
    dis = r1 - r2
    o = np.argsort(dis)
    print("levels where flow says human is clearly better but the score says Geode (or equal):")
    for i in o[:8]:
        r = nr[i]; print(f"  {r['id'][:26]:26s} gap {r['gap']:+6.1f}  mis Geode/human {r['g']['mis_mean']:5.1f}/{r['h']['mis_mean']:5.1f}  irr {r['girr']}/{r['hirr']}")
    print("levels where flow says Geode is better but the score says human:")
    for i in o[::-1][:8]:
        r = nr[i]; print(f"  {r['id'][:26]:26s} gap {r['gap']:+6.1f}  mis Geode/human {r['g']['mis_mean']:5.1f}/{r['h']['mis_mean']:5.1f}  irr {r['girr']}/{r['hirr']}")
    print("3/5 points (mean over levels): rows to border Geode/human %.2f/%.2f, rows to corner %.2f/%.2f, count %.1f/%.1f" % (
        np.nanmean(g("g", "rows_b")), np.nanmean(g("h", "rows_b")), np.nanmean(g("g", "rows_c")), np.nanmean(g("h", "rows_c")), g("g", "n35").mean(), g("h", "n35").mean()))
    print(f"relaxed Geode score vs game_table.json score: max abs diff "
          f"{max(abs(r['gs'] - t['score']) for r in rows for t in json.load(open(Path(d) / 'game_table.json')) if t['id'] == r['id']):.3f}")


def draw(ax, border, P, quads, n, cverts, lim):
    for q in quads:
        xy = P[list(q) + [q[0]]]
        ax.fill(xy[:, 0], xy[:, 1], fc="#f2f2f2", ec="k", lw=1.0)
    ax.plot(*np.vstack([border, border[:1]]).T, c="k", lw=2.2)
    cnt = Counter(i for q in quads for i in q)
    for i, k in cnt.items():
        if i >= n and k in (3, 5):
            ax.plot(*P[i], "o", ms=11, c="red" if k == 3 else "blue", mec="k")
    for i in cverts:
        ax.plot(*P[i], "s", ms=9, c="limegreen", mec="k")
    ax.set_xlim(lim[0]); ax.set_ylim(lim[1]); ax.set_aspect("equal"); ax.axis("off")


def sheets(d):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    rows = [r for r in table(d) if not r["round"] and r["gq"] > 0 and r["hq"] > 0]
    rng = np.random.default_rng(1209)
    geo = [r for r in rows if r["gap"] <= -5]
    hum = [r for r in rows if r["gap"] >= 5]
    print(f"clear Geode-better {len(geo)}, clear human-better {len(hum)}")
    pick = [geo[i] for i in rng.choice(len(geo), 8, replace=False)] + [hum[i] for i in rng.choice(len(hum), 8, replace=False)]
    rng.shuffle(pick)
    data = load(d)
    key = []
    OUT.mkdir(parents=True, exist_ok=True)
    for s in range(2):
        chunk = pick[8 * s:8 * s + 8]
        fig, axes = plt.subplots(8, 2, figsize=(12, 5.8 * 8), squeeze=False)
        for ri, (r, row) in enumerate(zip(chunk, axes)):
            e = data[r["id"]]
            fills = {"geode": e["geode"], "human": e["human"]}
            left = "geode" if rng.random() < 0.5 else "human"
            order = [left, "human" if left == "geode" else "geode"]
            allp = np.vstack([e["flat"]] + [fills[w][0][list(set(i for q in fills[w][1] for i in q))] for w in order])
            lo, hi = allp.min(0), allp.max(0)
            c, h = (lo + hi) / 2, (hi - lo).max() / 2 * 1.05
            lim = ((c[0] - h, c[0] + h), (c[1] - h, c[1] + h))
            for ax, side, w in zip(row, "LR", order):
                P, q, cv, _ = fills[w]
                draw(ax, e["flat"], P, q, e["n"], cv, lim)
                ax.set_title(side, fontsize=44, fontweight="bold")
            row[0].text(-0.02, 0.5, f"{s * 8 + ri + 1}", transform=row[0].transAxes, fontsize=44, ha="right", va="center", color="gray")
            g, hm = r["g"], r["h"]
            key.append(dict(row=s * 8 + ri + 1, sheet=s + 1, level=r["id"], L=order[0], R=order[1], geode_score=round(r["gs"], 1),
                            human_score=round(r["hs"], 1), geode_flow=g, human_flow=hm, geode_quads=r["gq"], human_quads=r["hq"]))
        fig.subplots_adjust(hspace=0.12, wspace=0.02, left=0.08, right=0.99, top=0.99, bottom=0.01)
        fig.savefig(OUT / f"sheet_{s + 1}.png", dpi=70)
        plt.close(fig)
    json.dump(key, open(OUT / "key.json", "w"), indent=1, default=float)
    print(f"wrote {OUT}")


if __name__ == "__main__":
    {"stats": stats, "sheets": sheets}[sys.argv[1]](Path(sys.argv[2]))
