"""Centre-line version of the cut rules: arms and bands get rungs, branchings get a core with a middle point."""
import sys, math
S = sys.argv[1]; sys.path.insert(0, S)
src = open(S + '/rules.py').read()
exec(src[:src.index('D = load(S); keys')])   # helpers: kinks, corners, split, reflex_cut, neck_cut, star, solve
import numpy as np
from scipy.spatial import Delaunay, ConvexHull
old_solve = solve

def area_of(P): return abs(sum(cr(P[k - 1][0], P[k][0]) for k in range(len(P)))) / 2

def circle(a, b, c):
    d = 2 * cr(sub(b, a), sub(c, a))
    if abs(d) < 1e-12: return None
    u, v = sub(b, a), sub(c, a)
    uu, vv = u[0] ** 2 + u[1] ** 2, v[0] ** 2 + v[1] ** 2
    o = ((v[1] * uu - u[1] * vv) / d, (u[0] * vv - v[0] * uu) / d)
    return (a[0] + o[0], a[1] + o[1]), math.hypot(*o)

def skeleton(P):
    """Centre line from the Delaunay triangles of the border; twigs that only reach into a corner are pruned."""
    n = len(P)
    pts = np.array([p[0] for p in P])
    T = [tuple(map(int, t)) for t in Delaunay(pts).simplices
         if inside(P, tuple(pts[t].mean(axis=0))) and area_of([[tuple(pts[i])] for i in t]) > 1e-9]
    owner = {}
    for k, t in enumerate(T):
        for e in range(3):
            owner.setdefault(frozenset((t[e], t[(e + 1) % 3])), []).append(k)
    adj = {k: {} for k in range(len(T))}
    for e, f in owner.items():
        i, j = tuple(e)
        if len(f) == 2 and (i - j) % n not in (1, n - 1):
            adj[f[0]][f[1]] = (i, j); adj[f[1]][f[0]] = (i, j)
    node = {}
    for k, t in enumerate(T):
        c = circle(*(P[i][0] for i in t))
        mid = tuple(pts[list(t)].mean(axis=0))
        if not c or not inside(P, c[0]): c = (mid, min(dist(mid, P[i][0]) for i in t))
        node[k] = c
    while True:
        worst = None
        for leaf in [k for k in adj if len(adj[k]) == 1]:
            path = [leaf]; prev = None
            while True:
                nxt = [x for x in adj[path[-1]] if x != prev]
                if len(adj[path[-1]]) > 2 or not nxt: break
                prev = path[-1]; path.append(nxt[0])
            j = path[-1]
            if len(adj[j]) < 3: continue
            reach = max(dist(node[j][0], P[i][0]) for k in path[:-1] for i in T[k])
            rel = reach / max(node[j][1], 1e-9)
            if rel < 1.65 and (worst is None or rel < worst[0]): worst = (rel, path)
        if not worst: return T, adj, node
        for k in worst[1][:-1]:
            for x in adj.pop(k): adj[x].pop(k, None)

def branches(adj, node):
    """Junctions grouped into cores, and the paths leaving them."""
    junctions = [k for k in adj if len(adj[k]) >= 3]
    core = {}
    for j in sorted(junctions, key=lambda k: -node[k][1]):
        near = [c for c in set(core.values()) if dist(node[c][0], node[j][0]) < node[c][1]]
        core[j] = near[0] if near else j
    paths, seen = [], set()
    starts = junctions or [k for k in adj if len(adj[k]) == 1][:1]
    for s in starts:
        for x in adj[s]:
            if (s, x) in seen: continue
            path = [s, x]
            while len(adj[path[-1]]) == 2:
                path.append(next(y for y in adj[path[-1]] if y != path[-2]))
            seen.add((path[-1], path[-2])); seen.add((s, x))
            if core.get(path[0], -1) != core.get(path[-1], -2): paths.append(path)
    return core, paths

def rungs(P, h, adj, node, path, start, end_free):
    """Cross cuts along a path from index `start`: at the border's corners, then evenly, about 1.5 widths apart."""
    cross = [adj[a][b] for a, b in zip(path, path[1:])]
    s = [0.0]
    for a, b in zip(path, path[1:]): s.append(s[-1] + dist(node[a][0], node[b][0]))
    here = range(start, len(cross))
    if not here: return []
    size = [dist(P[i][0], P[j][0]) for i, j in cross]
    width = sorted(size[k] for k in here)[len(here) * 9 // 10]   # judged by the wide end, so a tapering tip stays whole
    lo = s[start]
    hi = s[-1]
    def square(k):
        # a cross cut leaves both borders about at a right angle to the way the centre line runs
        a, b = node[path[max(k - 2, 0)]][0], node[path[min(k + 3, len(path) - 1)]][0]
        i, j = cross[k]
        return abs(abs(ang(sub(b, a), sub(P[j][0], P[i][0]))) - 90) < 30
    def leftover(k):
        # a cut must not shave off a sliver or a corner
        i, j = sorted(cross[k])
        return min(area_of(P[i:j + 1]), area_of(P[j:] + P[:i + 1]))
    good = [k for k in here if square(k) and leftover(k) > 0.6 * width * min(width, size[k])]
    if not good: return []
    # pieces as long as the band is wide where they are, but never judged narrower than half the usual width
    knots = [(lo, 0.0)]
    for k in list(here) + [None]:
        x = hi if k is None else min(max(s[k], knots[-1][0]), hi)
        w = width
        knots.append((x, knots[-1][1] + (x - knots[-1][0]) / w))
    def units(x): return float(np.interp(x, [a for a, _ in knots], [b for _, b in knots]))
    def place(u): return float(np.interp(u, [b for _, b in knots], [a for a, _ in knots]))
    def best_at(want):
        near = [k for k in good if abs(s[k] - want) <= 0.25 * width] or [min(good, key=lambda k: abs(s[k] - want))]
        return min(near, key=lambda k: size[k] + abs(s[k] - want))
    fixed = []
    for i, k in corners(P, 30):
        mine = [c for c in good if i in cross[c]]
        if not mine: continue
        c = min(mine, key=lambda c: size[c])
        if min(units(s[c]), units(hi) - units(s[c])) > 0.7 and all(abs(units(s[c]) - units(s[f])) > 0.8 for f in fixed):
            fixed.append(c)
    stops = [0.0] + sorted(units(s[c]) for c in fixed) + [units(hi)]
    cuts = list(fixed)
    for a, b in zip(stops, stops[1:]):
        m = max(1, int(b - a + 0.5))
        cuts += [best_at(place(a + (b - a) * k / m)) for k in range(1, m)]
    return [cross[c] for c in cuts]

def centroid(P):
    a = x = y = 0.0
    for k in range(len(P)):
        p, q = P[k - 1][0], P[k][0]
        c = cr(p, q); a += c; x += (p[0] + q[0]) * c; y += (p[1] + q[1]) * c
    return (x / (3 * a), y / (3 * a))

def bounds(P):
    """The smallest rectangle around: (area, direction of its long side, long, short)."""
    pts = np.array([p[0] for p in P]); hull = pts[ConvexHull(pts).vertices]
    best = None
    for k in range(len(hull)):
        d = hull[k] - hull[k - 1]; d = d / np.linalg.norm(d)
        u, v = hull @ d, hull @ np.array([-d[1], d[0]])
        a, b = u.max() - u.min(), v.max() - v.min()
        if best is None or a * b < best[0]:
            best = (a * b, (d[0], d[1]) if a >= b else (-d[1], d[0]), max(a, b), min(a, b))
    return best

def line_cut(P, o, d):
    """The two border points where the line through o along d leaves the shape, nearest o on each side."""
    n = len(P); hits = {}
    for e in range(n):
        c, f = P[e][0], P[(e + 1) % n][0]
        den = cr(d, sub(f, c))
        if abs(den) < 1e-12: continue
        t = cr(sub(c, o), sub(f, c)) / den; u = cr(sub(c, o), d) / den
        if -1e-9 <= u <= 1 + 1e-9:
            side = t > 0
            if side not in hits or abs(t) < hits[side][0]: hits[side] = (abs(t), e if u < 0.5 else (e + 1) % n)
    return (hits[True][1], hits[False][1]) if len(hits) == 2 else None

def mirror_cut(P):
    """Cut a mirror-symmetric shape along its axis, if that axis crosses the long way."""
    o = centroid(P); long = bounds(P)[1]
    pts = np.array([p[0] for p in P]); a = pts; b = np.roll(pts, -1, axis=0); ab = b - a
    best = None
    for deg in range(180):
        d = np.array([math.cos(math.radians(deg)), math.sin(math.radians(deg))])
        if abs(d @ np.array(long)) > math.cos(math.radians(55)): continue
        r = pts - o; m = o + 2 * np.outer(r @ d, d) - r
        t = np.clip(((m[:, None] - a) * ab).sum(-1) / np.maximum((ab * ab).sum(-1), 1e-12), 0, 1)
        off = np.linalg.norm(m[:, None] - (a + t[..., None] * ab), axis=-1).min(1)
        score = np.quantile(off, 0.95) / math.sqrt(area_of(P))
        if best is None or score < best[0]: best = (score, tuple(d))
    if not best or best[0] > 0.05: return None
    c = line_cut(P, o, best[1])
    return c if c and clear(P, *c) else None

def rectangle(P, h, lines, log, depth):
    """Near enough a rectangle: carry straight on what already meets a side, then cut into near squares."""
    _, d, long, short = bounds(P)
    across = (-d[1], d[0]); o = centroid(P); n = len(P)
    along = lambda p, u: (p[0] - o[0]) * u[0] + (p[1] - o[1]) * u[1]
    ends = [i for i, k in corners(P, 40) if k > 0]
    for i in range(n):
        if not P[i][1] or any(dist(P[i][0], P[e][0]) < 1.6 * h for e in ends): continue
        # which side it sits on decides which way it runs
        u = across if abs(along(P[i][0], across)) / short > abs(along(P[i][0], d)) / long else d
        c = line_cut(P, (P[i][0][0] - o[0] * 0, P[i][0][1]), u)
        far_side = [j for j in range(n) if abs(along(P[j][0], (-u[1], u[0])) - along(P[i][0], (-u[1], u[0]))) < 0.8 * h
                    and along(P[j][0], u) * along(P[i][0], u) < 0 and clear(P, i, j)]
        if not far_side: continue
        j = min(far_side, key=lambda j: (not P[j][1], dist(P[i][0], P[j][0])))
        A, B, line = split(P, i, j, h)
        if min(area_of(A), area_of(B)) < 3 * h * h: continue
        lines.append(line); log.append('carry on')
        rectangle(A, h, lines, log, depth + 1); rectangle(B, h, lines, log, depth + 1); return
    m = int(long / short + 0.5)
    if m < 2 or depth > 8: return
    want = -long / 2 + long * (m // 2) / m
    mid = (o[0] + d[0] * want, o[1] + d[1] * want)
    c = line_cut(P, mid, across)
    if c and clear(P, *c):
        A, B, line = split(P, c[0], c[1], h); lines.append(line); log.append('rung')
        rectangle(A, h, lines, log, depth + 1); rectangle(B, h, lines, log, depth + 1)

def half(P, h, lines, log):
    """Half of a symmetric shape: rungs along its longest centre line, nothing else."""
    T, adj, node = skeleton(P)
    def farthest(a):
        seen = {a: [a]}; todo = [a]
        for k in todo:
            for x in adj[k]:
                if x not in seen: seen[x] = seen[k] + [x]; todo.append(x)
        return max(seen.values(), key=lambda p: sum(dist(node[i][0], node[j][0]) for i, j in zip(p, p[1:])))
    path = farthest(farthest(next(iter(adj)))[-1])
    lines.extend((P[i][0], P[j][0]) for i, j in rungs(P, h, adj, node, path, 0, True))

def solve(P, h, lines, log, depth=0):
    n = len(P)
    if n < 8 or depth > 8 or (depth and area_of(P) < 6 * h * h): return
    for name, find in (('neck', neck_cut), ('inward corner', reflex_cut)):
        cut = find(P, h)
        if cut:
            A, B, line = split(P, cut[1], cut[2], h)
            if name == 'inward corner' or min(area_of(A), area_of(B)) > 3 * h * h:
                lines.append(line); log.append(name)
                solve(A, h, lines, log, depth + 1); solve(B, h, lines, log, depth + 1); return
    if area_of(P) > 0.85 * bounds(P)[0]:
        return rectangle(P, h, lines, log, depth)
    conv = sorted(i for i, k in corners(P, 35) if k > 0)
    if len(conv) < 2:
        return old_solve(P, h, lines, log, depth)
    T, adj, node = skeleton(P)
    core, paths = branches(adj, node)
    hull = ConvexHull(np.array([p[0] for p in P])).volume
    solid = area_of(P) / hull
    w = np.linalg.eigvalsh(np.cov(np.array([p[0] for p in P]).T))
    slim = math.sqrt(w[1] / max(w[0], 1e-9))
    if len(conv) in (3, 5, 6) and slim < 2 and solid > 0.78 and convex_enough(P, conv):
        log.append(f'{len(conv)}-gon'); return star(P, conv, lines)
    cut = mirror_cut(P) if depth < 2 and not core and len(conv) != 2 else None
    if cut:
        A, B, line = split(P, cut[0], cut[1], h); lines.append(line); log.append('halve')
        half(A, h, lines, log); half(B, h, lines, log); return
    if not core:
        if len(conv) == 2: return old_solve(P, h, lines, log, depth)
        if len(conv) == 4 and solid > 0.85: return old_solve(P, h, lines, log, depth)
        if not paths: return
        log.append('band'); path = paths[0]
        lines.extend((P[i][0], P[j][0]) for i, j in rungs(P, h, adj, node, path, 0, True))
        return
    log.append(f'{len(set(core.values()))} core(s)')
    gates = {c: [] for c in set(core.values())}
    for path in paths:
        ends = [(path, core.get(path[0])), (path[::-1], core.get(path[-1]))]
        used = []
        for way, c in ends:
            if c is None: used.append(0); continue
            centre, R = node[c]
            cross = [adj[a][b] for a, b in zip(way, way[1:])]
            out = next((k for k in range(len(cross)) if dist(node[way[k + 1]][0], centre) >= R), None)
            if out is None: used.append(len(cross)); continue
            near = range(out, min(len(cross), out + 4))
            k = min(near, key=lambda k: dist(P[cross[k][0]][0], P[cross[k][1]][0]))
            gates[c].append(cross[k]); lines.append((P[cross[k][0]][0], P[cross[k][1]][0])); used.append(k + 1)
        way, c = ends[0] if ends[0][1] is not None else ends[1]
        if c is None: continue
        free = ends[1][1] is None or ends[0][1] is None
        skip = used[0] if ends[0][1] is not None else used[1]
        lines.extend((P[i][0], P[j][0]) for i, j in rungs(P, h, adj, node, way, skip, free))
    for c, mine in gates.items():
        if not mine: continue
        centre = node[c][0]
        # the core's own border runs between one gate and the next: join the middle to the nearest point of each stretch
        arcs = [tuple(sorted(g)) for g in mine]
        behind = set()
        for i, j in arcs:
            a, b = set(range(i + 1, j)), set(range(j + 1, n)) | set(range(i))
            mid_a = [dist(P[k][0], centre) for k in a]
            arm = a if not (a and inside([P[k] for k in sorted(set(range(n)) - a)], centre)) is False else b
            behind |= a if not inside([P[k] for k in sorted(set(range(n)) - a)], centre) is False else b
        ends = sorted({e for g in arcs for e in g})
        free = [k for k in range(n) if k not in behind]
        stretches, run = [], []
        for k in free:
            if run and (k != run[-1] + 1): stretches.append(run); run = []
            run.append(k)
            if k in ends and len(run) > 1: stretches.append(run); run = [k]
        if run: stretches.append(run)
        for run in stretches:
            if len(run) < 4: continue
            k = min(run, key=lambda k: dist(P[k][0], centre))
            lines.append((centre, P[k][0]))

D = load(S); keys = list(D)
picks = [(2, 'arch band'), (34, 'half ring'), (43, 'ring with a slit'), (57, 'round cap'), (None, 'face with a hole'), (9, 'bitten face'), (18, 'dome panel'), (62, 'three-pointed'),
         (42, 'hourglass'), (44, 'hill on a flat edge'), (21, 'half moon'), (3, 'hooked strip'), (38, 'T shape'), (29, 'bent elbow'), (101, 'three lobes'), (4, 'plain long rectangle')]
exec(open(S + '/seams.py').read())
tail = src[src.index('font = ImageFont'):].replace("rules_{page + 1}", "skel_{page + 1}")
call = "solve(P, h, lines, log)" + chr(10)
assert call in tail
exec(tail.replace(call, "solve(P, h, lines, log); lines = seams(P, lines, h)" + chr(10)))
