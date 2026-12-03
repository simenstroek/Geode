# No cut may stop part-way along another: nearly-meeting cuts are joined, the rest are carried on to the border.
def seams(P, lines, h):
    pts = [p[0] for p in P]; n = len(pts); tol = 0.06 * h
    V = list(pts)
    def vid(p):
        for k, q in enumerate(V):
            if dist(p, q) < tol: return k
        V.append(p); return len(V) - 1
    cuts = [(vid(a), vid(b)) for a, b in lines]
    E = {frozenset((k, (k + 1) % n)) for k in range(n)}
    for a, b in cuts:
        if a == b: continue
        d = sub(V[b], V[a]); L2 = d[0] ** 2 + d[1] ** 2
        on = []
        for k, q in enumerate(V):
            t = ((q[0] - V[a][0]) * d[0] + (q[1] - V[a][1]) * d[1]) / L2
            if 0 < t < 1 and abs(cr(d, sub(q, V[a]))) / math.sqrt(L2) < tol: on.append((t, k))
        chain_ = [a] + [k for _, k in sorted(on)] + [b]
        E |= {frozenset(e) for e in zip(chain_, chain_[1:])}

    def nbrs():
        N = {}
        for e in E:
            i, j = tuple(e); N.setdefault(i, set()).add(j); N.setdefault(j, set()).add(i)
        return N
    def heading(i, j): return math.atan2(V[j][1] - V[i][1], V[j][0] - V[i][0])
    def hanging(N):
        """Inner points where one cut meets a line that runs straight through: (point, stem end, the two line ends)."""
        out = []
        for v, nb in N.items():
            if v < n or len(nb) != 3: continue
            around = sorted(nb, key=lambda j: heading(v, j))
            for k in range(3):
                a, b = around[k], around[(k + 1) % 3]
                if (heading(v, b) - heading(v, a)) % math.tau > math.radians(155):
                    out.append((v, around[(k + 2) % 3], a, b))
        return out

    # two cuts meeting a line from opposite sides close together become one crossing
    while True:
        N = nbrs(); H = {v: s for v, s, _, _ in hanging(N)}; done = True
        pairs = sorted((dist(V[u], V[v]), u, v) for u in H for v in H if u < v and v in N[u] and H[u] != v and H[v] != u)
        for d, u, v in pairs:
            line = sub(V[v], V[u])
            if cr(line, sub(V[H[u]], V[u])) * cr(line, sub(V[H[v]], V[v])) >= 0: continue
            if d > 0.6 * min(dist(V[u], V[H[u]]), dist(V[v], V[H[v]])): continue
            V[u] = lerp(V[u], V[v], 0.5)
            E.discard(frozenset((u, v)))
            for j in list(N[v]):
                if j != u: E.discard(frozenset((v, j))); E.add(frozenset((u, j)))
            done = False; break
        if done: break

    def face(N, a, b):
        """The face on the left of a->b, counter-clockwise."""
        f = [a]
        while b != f[0] and len(f) < 4 * len(V):
            f.append(b)
            back = heading(b, a)
            c = min((j for j in N[b] if j != a), key=lambda j: (back - heading(b, j)) % math.tau, default=a)
            a, b = b, c
        return f

    for _ in range(150):
        N = nbrs(); H = hanging(N)
        if not H: break
        v, s, a, b = H[0]
        d = sub(V[v], V[s]); stem = math.hypot(*d)
        # the face that sees v in the middle of a side lies between a and b
        f = face(N, v, a)
        hit = None
        for x, y in zip(f, f[1:] + f[:1]):
            if v in (x, y): continue
            den = cr(d, sub(V[y], V[x]))
            if abs(den) < 1e-12: continue
            t = cr(sub(V[x], V[v]), sub(V[y], V[x])) / den; u = cr(sub(V[x], V[v]), d) / den
            if t > 1e-6 and -1e-6 <= u <= 1 + 1e-6 and (hit is None or t < hit[0]): hit = (t, x, y, u)
        if not hit: break
        t, x, y, u = hit
        p = (V[v][0] + d[0] * t, V[v][1] + d[1] * t)
        waiting = {w for w, _, _, _ in H}
        near = [k for k in f if k != v and k not in (a, b) and dist(V[k], p) < (0.5 if k in waiting else 0.3) * stem]
        if near:
            w = min(near, key=lambda k: (k not in waiting, dist(V[k], p)))
        elif frozenset((x, y)) in E and x < n and y < n and abs(x - y) in (1, n - 1):
            w = x if u < 0.5 else y
        else:
            w = len(V); V.append(p)
            E.discard(frozenset((x, y))); E |= {frozenset((x, w)), frozenset((w, y))}
        E.add(frozenset((v, w)))
    left = len(hanging(nbrs()))
    print('   cuts left stopping on a line:', left)
    border = {frozenset((k, (k + 1) % n)) for k in range(n)}
    return [(V[i], V[j]) for i, j in (tuple(e) for e in E - border)]
