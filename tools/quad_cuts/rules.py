"""2D check of the user's cut rules on the 16 sheet shapes: draws the computed cuts, fills nothing."""
import sys, math
S = sys.argv[1]; sys.path.insert(0, S)
from lib import *

def sub(a, b): return (a[0] - b[0], a[1] - b[1])
def dist(a, b): return math.hypot(*sub(a, b))
def cr(u, v): return u[0] * v[1] - u[1] * v[0]
def ang(u, v): return math.degrees(math.atan2(cr(u, v), u[0] * v[0] + u[1] * v[1]))
def lerp(a, b, t): return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)

# A piece is a counter-clockwise list of [point, mark]; mark = where an earlier cut ended.
def kinks(P):
    n = len(P)
    t = [ang(sub(P[i][0], P[i - 1][0]), sub(P[(i + 1) % n][0], P[i][0])) for i in range(n)]
    out = []
    for i in range(n):
        near = sorted(t[(i + k) % n] for k in range(-6, 7))
        out.append(sum(t[(i + k) % n] for k in (-1, 0, 1)) - 3 * near[len(near) // 2])
    return out, t

def corners(P, least):
    """Indices of kinks stronger than `least` degrees, strongest first, three steps apart."""
    k, t = kinks(P); n = len(P)
    # sharpest vertex first, so the corner lands on the point and not beside it
    order = sorted((i for i in range(n) if abs(k[i]) > least), key=lambda i: (-abs(t[i]), -abs(k[i])))
    got = []
    for i in order:
        if all(min((i - j) % n, (j - i) % n) > 2 for j, _ in got):
            got.append((i, k[i]))
    return got

def inside(P, p):
    odd = False
    for i in range(len(P)):
        a, b = P[i - 1][0], P[i][0]
        if (a[1] > p[1]) != (b[1] > p[1]) and p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]):
            odd = not odd
    return odd

def clear(P, i, j):
    n = len(P); a, b = P[i][0], P[j][0]
    if min((i - j) % n, (j - i) % n) < 2 or not inside(P, lerp(a, b, 0.5)): return False
    for k in range(n):
        c, d = P[k - 1][0], P[k][0]
        if cr(sub(b, a), sub(c, a)) * cr(sub(b, a), sub(d, a)) < 0 and cr(sub(d, c), sub(a, c)) * cr(sub(d, c), sub(b, c)) < 0:
            return False
    return True

def split(P, i, j, h):
    i, j = sorted((i, j)); a, b = P[i][0], P[j][0]
    m = max(1, round(dist(a, b) / h))
    line = [[lerp(a, b, k / m), False] for k in range(1, m)]
    A = [list(x) for x in P[i:j + 1]] + line[::-1]
    B = [list(x) for x in P[j:] + P[:i + 1]] + [list(x) for x in line]
    for Q in (A, B):
        for x in Q:
            if x[0] == a or x[0] == b: x[1] = True
    return A, B, (a, b)

def reflex_cut(P, h):
    """An inward corner runs one of its sides straight on to the far border: shortest such cut."""
    n = len(P); marked = {i for i, _ in corners(P, 30)} | {i for i in range(n) if P[i][1]}
    best = None
    for i, k in corners(P, 40):
        if k >= 0 or P[i][1]: continue
        for d in (sub(P[i][0], P[i - 3][0]), sub(P[i][0], P[(i + 3) % n][0])):
            hit = None
            for e in range(n):
                c, f = P[e][0], P[(e + 1) % n][0]
                den = cr(d, sub(f, c))
                if abs(den) < 1e-12 or e == i or (e + 1) % n == i: continue
                s = cr(sub(c, P[i][0]), sub(f, c)) / den; u = cr(sub(c, P[i][0]), d) / den
                if s > 1e-6 and -1e-6 <= u <= 1 + 1e-6 and (hit is None or s < hit[0]):
                    hit = (s, e if u < 0.5 else (e + 1) % n)
            if not hit: continue
            j = hit[1]
            near = [m for m in marked if m != i and dist(P[m][0], P[j][0]) <= 1.3 * h]
            if near: j = min(near, key=lambda m: dist(P[m][0], P[j][0]))
            if clear(P, i, j):
                L = dist(P[i][0], P[j][0])
                if best is None or L < best[0]: best = (L, i, j)
    return best

def chain(P, i, j):
    n = len(P); return [(i + k) % n for k in range((j - i) % n + 1)]

def length(P, c): return sum(dist(P[a][0], P[b][0]) for a, b in zip(c, c[1:]))

def at(P, c, t):
    """Index on chain c nearest to the share t of its length."""
    want = t * length(P, c); gone = 0; best = (1e30, c[0])
    for k, i in enumerate(c):
        if k: gone += dist(P[c[k - 1]][0], P[i][0])
        if abs(gone - want) < best[0]: best = (abs(gone - want), i)
    return best[1]

def share(P, c, i): return length(P, c[:c.index(i) + 1]) / max(length(P, c), 1e-9)

def star(P, ends, lines):
    """One new vertex inside, joined to the middle of every side."""
    n = len(P); mids = []
    for k, a in enumerate(ends):
        c = chain(P, a, ends[(k + 1) % len(ends)])
        marked = [i for i in c[1:-1] if P[i][1] and 0.25 < share(P, c, i) < 0.75]
        mids.append(P[min(marked, key=lambda i: abs(share(P, c, i) - 0.5)) if marked else at(P, c, 0.5)][0])
    mid = (sum(p[0] for p in mids) / len(mids), sum(p[1] for p in mids) / len(mids))
    lines.extend((mid, p) for p in mids)

def neck_cut(P, h):
    """A waist: a short way across between two inward-curving borders, wider on both sides of it."""
    n = len(P); t = kinks(P)[1]
    bend = [sum(t[(i + k) % n] for k in range(-4, 5)) for i in range(n)]
    best = None
    for i in range(n):
        for j in range(i + 8, n):
            if i + n - j < 8 or bend[i] > -15 or bend[j] > -15: continue
            L = dist(P[i][0], P[j][0])
            if best and L >= best[0]: continue
            d = sub(P[j][0], P[i][0])
            if any(abs(abs(ang(sub(P[(k + 2) % n][0], P[k - 2][0]), d)) - 90) > 20 for k in (i, j)): continue
            wider = [dist(P[(i - s) % n][0], P[(j + s) % n][0]) for s in (-5, 5)]
            if min(wider) < 1.3 * L + h or not clear(P, i, j): continue
            best = (L, i, j)
    return best

def convex_enough(P, ends):
    n = len(P)
    mid = [P[at(P, chain(P, a, ends[(k + 1) % len(ends)]), 0.5)][0] for k, a in enumerate(ends)]
    c = (sum(p[0] for p in mid) / len(mid), sum(p[1] for p in mid) / len(mid))
    if not inside(P, c): return False
    for m in mid:
        for k in range(n):
            a, b = P[k - 1][0], P[k][0]
            if a != m and b != m and cr(sub(m, c), sub(a, c)) * cr(sub(m, c), sub(b, c)) < 0 and cr(sub(b, a), sub(c, a)) * cr(sub(b, a), sub(m, a)) < 0:
                return False
    return True

def solve(P, h, lines, log, depth=0):
    n = len(P)
    if n < 8 or depth > 12: return
    # a piece thinner than two steps is left as it is
    area = abs(sum(cr(P[k - 1][0], P[k][0]) for k in range(n))) / 2
    if depth and area < 5 * h * h: return
    cut = neck_cut(P, h)
    if cut:
        A, B, line = split(P, cut[1], cut[2], h); lines.append(line); log.append('neck')
        solve(A, h, lines, log, depth + 1); solve(B, h, lines, log, depth + 1); return
    cut = reflex_cut(P, h)
    if cut:
        A, B, line = split(P, cut[1], cut[2], h); lines.append(line); log.append('inward corner')
        solve(A, h, lines, log, depth + 1); solve(B, h, lines, log, depth + 1); return
    conv = sorted(i for i, k in corners(P, 35) if k > 0)
    if len(conv) < 2:
        log.append('round'); return star(P, [at(P, list(range(n)), t) for t in (0.125, 0.375, 0.625, 0.875)], lines)
    if len(conv) in (2, 3) and len(conv) == 2:
        log.append('two corners')
        a = chain(P, conv[0], conv[1]); b = chain(P, conv[1], conv[0])[::-1]
        pa = [P[at(P, a, t)][0] for t in (1 / 3, 2 / 3)]; pb = [P[at(P, b, t)][0] for t in (1 / 3, 2 / 3)]
        q = [lerp(pa[k], pb[k], 0.5) for k in (0, 1)]
        q = [lerp(q[0], q[1], 0.12), lerp(q[1], q[0], 0.12)]
        lines.append((q[0], q[1]))
        for k in (0, 1): lines.extend([(pa[k], q[k]), (q[k], pb[k])])
        return
    if len(conv) != 4:
        if not convex_enough(P, conv):
            log.append(f'STUCK {len(conv)}'); stuck.append(P); return
        log.append(f'{len(conv)}-gon'); return star(P, conv, lines)
    side = [chain(P, conv[k], conv[(k + 1) % 4]) for k in range(4)]
    L = [length(P, s) for s in side]
    # A point on a side where something already meets it, or where it bends a little, runs straight across.
    mild = {i for i, k in corners(P, 18)}
    todo = []
    for k in range(4):
        for i in side[k][1:-1]:
            if (P[i][1] or i in mild) and min(length(P, chain(P, side[k][0], i)), length(P, chain(P, i, side[k][-1]))) > 1.4 * h:
                other = side[(k + 2) % 4][::-1]
                want = share(P, side[k], i)
                j = at(P, other[1:-1] or other, want)
                near = [m for m in other[1:-1] if (P[m][1] or m in mild) and dist(P[m][0], P[j][0]) <= 3 * h]
                if near: j = min(near, key=lambda m: dist(P[m][0], P[j][0]))
                if clear(P, i, j):
                    todo.append((not P[i][1], dist(P[i][0], P[j][0]), i, j))
    if todo:
        _, _, i, j = min(todo)
        A, B, line = split(P, i, j, h); lines.append(line); log.append('run across')
        solve(A, h, lines, log, depth + 1); solve(B, h, lines, log, depth + 1); return
    # Rungs: a long piece is cut into near-square ones.
    long = 0 if L[0] + L[2] > L[1] + L[3] else 1
    a, b = side[long], side[long + 2][::-1]
    width = (L[(long + 1) % 4] + L[(long + 3) % 4]) / 2
    turned = abs(sum(kinks(P)[1][i] for i in a[1:-1]))
    m = max(round((L[long] + L[long + 2]) / 2 / width), 1)
    if max(L[long], L[long + 2]) < 1.6 * width: m = 1
    if m < 2: return
    k = m // 2
    i, j = at(P, a, k / m), at(P, b, k / m)
    if clear(P, i, j):
        A, B, line = split(P, i, j, h); lines.append(line); log.append('rung')
        solve(A, h, lines, log, depth + 1); solve(B, h, lines, log, depth + 1)

stuck = []
D = load(S); keys = list(D)
picks = [(2, 'arch band'), (34, 'half ring'), (43, 'ring with a slit'), (57, 'round cap'), (None, 'face with a hole'), (9, 'bitten face'), (18, 'dome panel'), (62, 'three-pointed'),
         (42, 'hourglass'), (44, 'hill on a flat edge'), (21, 'half moon'), (3, 'hooked strip'), (38, 'T shape'), (29, 'bent elbow'), (101, 'three lobes'), (4, 'plain long rectangle')]
font = ImageFont.truetype('C:/Windows/Fonts/segoeui.ttf', 34)
W, H = 1200, 1100
for page in range(2):
    im = Image.new('RGB', (W * 2, H * 4), 'white'); g = ImageDraw.Draw(im)
    for slot, (i, name) in enumerate(picks[page * 8:page * 8 + 8]):
        num = page * 8 + slot + 1; x = slot % 2 * W; y = slot // 2 * H
        g.rectangle((x, y, x + W - 1, y + H - 1), outline=(170, 170, 170), width=2)
        g.text((x + 20, y + 14), f'{num}. {name}', fill=(0, 0, 0), font=font)
        if i is None:
            g.text((x + 20, y + 70), 'not done: holes are not handled yet', fill=(200, 0, 0), font=font); continue
        B = [tuple(p) for p in D[keys[i]][1]]
        box = (x + 60, y + 160, x + W - 60, y + H - 50)
        outline(g, B, box, 6 if len(B) < 120 else 5)
        area = sum(cr(B[k - 1], B[k]) for k in range(len(B)))
        P = [[p, False] for p in (B if area > 0 else B[::-1])]
        h = sum(dist(B[k - 1], B[k]) for k in range(len(B))) / len(B)
        lines = []; log = []; stuck.clear()
        solve(P, h, lines, log)
        lx, hx = min(p[0] for p in B), max(p[0] for p in B); ly, hy = min(p[1] for p in B), max(p[1] for p in B)
        k = min((box[2] - box[0]) / (hx - lx), (box[3] - box[1]) / (hy - ly))
        ox = (box[0] + box[2]) / 2 - k * (lx + hx) / 2; oy = (box[1] + box[3]) / 2 + k * (ly + hy) / 2
        q = lambda p: (ox + k * p[0], oy - k * p[1])
        for a, b in lines:
            g.line([q(a), q(b)], fill=(220, 20, 20), width=5)
            for p in (q(a), q(b)): g.ellipse((p[0] - 9, p[1] - 9, p[0] + 9, p[1] + 9), fill=(20, 80, 240))
        for Q in stuck:
            c = (sum(p[0][0] for p in Q) / len(Q), sum(p[0][1] for p in Q) / len(Q))
            g.polygon([q(p[0]) for p in Q], outline=(240, 140, 0), width=7)
        print(num, name, log)
    im.save(f'{S}/rules_{page + 1}.png')
