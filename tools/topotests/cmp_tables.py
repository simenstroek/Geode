"""python cmp_tables.py <table A> <table B>: per-run changes in patches, flipped, crossing, folded, bad, and totals."""
import re, sys
def read(p):
    out = {}
    for line in open(p):
        w = line.split()
        if len(w) < 4: continue
        kv = dict(x.split("=", 1) for x in w[2:] if "=" in x)
        out[(w[0], w[1])] = kv
    return out
a, b = read(sys.argv[1]), read(sys.argv[2])
keys = ["patches", "quads", "flipped", "crossing", "folded", "bad"]
tot = {k: [0.0, 0.0] for k in keys}
for key in sorted(a):
    if key not in b: continue
    row = []
    for k in keys:
        x, y = float(a[key].get(k, 0)), float(b[key].get(k, 0))
        tot[k][0] += x; tot[k][1] += y
        if k != "quads" and x != y: row.append(f"{k} {x:g}->{y:g}")
    if row: print(key[0], key[1], ", ".join(row))
print("TOTAL", ", ".join(f"{k} {tot[k][0]:g}->{tot[k][1]:g}" for k in keys))
