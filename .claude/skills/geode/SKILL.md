---
name: geode
description: Use when asked to make or change Geode graphs (.noisegraph, .meshgraph), SDF shapes or terrains, to build 3D content from signed distance fields, to export Nanite terrain chunks to Unreal, or to check Geode output visually. Drives the geode.exe command line (schema, build, validate, run, preview).
---

# Geode

Read `AGENTS.md` at the repo root first: it is the full guide (commands, spec format, units, pitfalls). The short version:

1. `geode --schema` to see the node kinds and their settings; never guess a setting name.
2. Write a spec (`{"nodes": {...}, "edges": [[from, to, port]]}`, see `examples/Specs/`) and `geode --build spec.json out.meshgraph`.
3. `geode --validate out.meshgraph`, then `geode --headless --mesh-graph out.meshgraph`.
   For a **shape**, write a `.sdf` spec (see AGENTS.md, "Making a shape") and `geode --build shape.json out.sdf`; angles are degrees, cylinders run along Y (`axis`, or `from`/`to` + `radius`).
4. `geode --preview result.obj shot.png [--up y]` (a `.sdf` also takes `--view iso,front` and `--highlight NAME`) and read the PNG after every step that changes geometry.
5. Ask yourself, at each step, whether a human artist would do it this way; note the friction and fix the tool, not just the scene.

Do not kill `geode.exe` by name (the user may have it open). Do not overwrite the user's hand-made library; use a scratch folder.
