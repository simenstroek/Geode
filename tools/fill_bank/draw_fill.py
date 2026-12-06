"""Draws .fill files of target/game (tools/fill_bank/game_levels.py) as a sheet: irregular points red (3) / blue (5) / black (other).
  python draw_fill.py <game dir> <out.png> id1 id2 ..."""
import sys
from collections import Counter
from pathlib import Path
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

def main():
    d, out, ids = Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
    cols = min(5, len(ids)); rows = (len(ids) + cols - 1) // cols
    fig, axes = plt.subplots(rows, cols, figsize=(4 * cols, 4 * rows), squeeze=False)
    for ax in axes.flat: ax.axis("off")
    for ax, pid in zip(axes.flat, ids):
        lv = (d / f"{pid}.level").read_text().split("\n")
        n = int(lv[3]); cls = [int(l.split()[2]) for l in lv[4:4 + n]]
        forced = [int(l.split()[3]) for l in lv[4:4 + n]]
        pts, faces, border = [], [], []
        for line in (d / f"{pid}.fill").read_text().splitlines():
            w = line.split()
            if w[0] == "b": border = [int(x) for x in w[1:]]
            elif w[0] == "v": pts.append([float(w[1]), float(w[2])])
            elif w[0] == "f": faces.append([int(x) for x in w[1:]])
        pts = np.array(pts); nb = len(border)
        usual = {}
        for i, k in enumerate(border):
            usual[i] = {1: 1, -1: 3, 0: 2}[cls[k]] if not forced[k] else 1
        cnt = Counter(i for q in faces for i in q)
        for q in faces:
            p = pts[q + [q[0]]]
            ax.fill(p[:, 0], p[:, 1], fc="#f4f4f4", ec="#444", lw=0.8)
        for i in range(len(pts)):
            v = cnt.get(i, 0); u = usual.get(i, 4)
            if v != u:
                ax.plot(*pts[i], "o", ms=7, mfc={3: "#e33", 5: "#36e"}.get(v, "k"), mec="k" if i >= nb else "#0a0", mew=1.2)
        ax.set_aspect("equal"); ax.set_title(f"{pid} q={len(faces)} irr={sum(1 for i in range(len(pts)) if cnt.get(i,0)!=usual.get(i,4))}", fontsize=8)
    fig.tight_layout(); fig.savefig(out, dpi=80)

main()
