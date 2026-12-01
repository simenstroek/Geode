"""Checks the spline rules on a file of isolated splines, one per layer, and its PLY exports from SDF Modeler.

    set SDF_SAMPLES=<folder with the .sdf and its exports>
    python fit_calibration.py NAME

The calibration file had, per layer: a precise spline at curvature 1, 0.5 and 1 with even radii (4 or 3 points), a
smooth spline of five points, the curvature-1 spline with one point marked `smooth`, and a precise five-point spline.
Exports named `NAME.sdf.ply`, `NAME.sdf - 1.ply`, ... are found as well as `NAME.ply`, `NAME - 1.ply`, ...
"""
import os
import sys
import numpy as np
from sdfcal import SDFS, load_ply, rot_xyz
from runlayers import layer_ply, load_sdf
from sdftree import spline_distance

name = sys.argv[1] if len(sys.argv) > 1 else 'SplineCalibration'
d = load_sdf(name)
for index, layer in enumerate(d['layers']):
    ply = layer_ply(name, index)
    if not os.path.exists(ply):
        ply = layer_ply(name + '.sdf', index)
    node = d['assemblies'][layer['assembly']]['shapes'][0]
    v, _ = load_ply(ply, 15000)
    f = np.stack([v[:, 0], v[:, 2], -v[:, 1]], 1)
    f = ((f - np.array(layer['position'])) @ rot_xyz(np.array(layer['rotation']))) / np.array(layer['scale'])
    e = np.abs(spline_distance(f, node))
    print(f"layer {index + 1} {layer['name']!r:36s} {node['spline_behavior']:8s} c={node['curvature']}: "
          f"median {np.median(e):.5f} p95 {np.percentile(e, 95):.5f}")
