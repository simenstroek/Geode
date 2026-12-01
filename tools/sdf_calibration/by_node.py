"""Error of a layer per top-level node: each exported vertex is credited to the node whose own surface is nearest.
Vertices inside the reach of a modifier (sub, emboss, deboss, push, avoid, shell, intersect) are left out with
CLEAN=1, so a node is judged where nothing else changes it.

    python by_node.py NAME [LAYER]
"""
import os
import sys
import numpy as np
from sdfcal import load_ply, rot_xyz
from sdftree import eval_nodes
from runlayers import layer_ply, load_sdf

name = sys.argv[1]
layer = int(sys.argv[2]) if len(sys.argv) > 2 else 0
d = load_sdf(name)
l = d['layers'][layer]
a = d['assemblies'][l['assembly']]
v, _ = load_ply(layer_ply(name, layer), 20000)
f = np.stack([v[:, 0], v[:, 2], -v[:, 1]], 1)
f = ((f - np.array(l['position'])) @ rot_xyz(np.array(l['rotation']))) / np.array(l['scale'])
total = np.abs(eval_nodes(f, a['shapes'], {}))
nodes = [n for n in a['shapes'] if not n.get('hidden')]
signed = np.stack([eval_nodes(f, [n], {}) for n in nodes], 1)
own = np.abs(signed)
owner = own.argmin(1)
keep = np.ones(len(f), bool)
if os.environ.get('CLEAN') == '1':
    for i, n in enumerate(nodes):
        if n['mode'] not in ('add', 'paint', 'none'):
            keep &= signed[:, i] > n['blend_strength'] + n['blend'] + 0.02
for i, n in enumerate(nodes):
    m = (owner == i) & keep
    if not m.any():
        continue
    e = total[m]
    extra = f"{n.get('spline_behavior')} c={n.get('curvature')}" if n['type'] == 'spline' else n.get('brush', '')
    print(f"{i:2d} {n['type']:6s} {n['mode']:7s} {extra:22s} n={m.sum():5d} median {np.median(e):.5f} p95 {np.percentile(e, 95):.5f} max {e.max():.4f}")
