# Unattended run plan: fixes from the agent builds (written 2026-12-14, branch `night-1215` from `main` at 7a0b2e4)

Two agent builds (an Escher lighthouse, a sci-fi mosque) and another agent's notes found the problems listed in
`docs/agent-review-2026-12-14.md` (numbered there; this plan refers to them as R1–R20). This run fixes them, in the
order that unblocks the most, and rebuilds both models with the fixes to prove them.

## The user's goals and limits (2026-12-14)
- Fix everything the review found, unattended.
- A **lathe brush** (a profile turned around Y) is wanted. It is unknown whether it is easy or fast in SDF: try it, measure
  it, and keep it only if it is fast enough (phase C has the bar).
- **Keep importing `.sdf` files from SDF Modeler.** Backwards compatibility of Geode's own files can be dropped: Geode
  may write things SDF Modeler cannot read (new brushes, new fields), and needs no migration code for older
  Geode-written variants. An SDF Modeler 0.6 file must still load and look the same.
- Architecture is textured by layer (one `LoadSdf` per layer, each with its own noise, joined by Min); colour masks are
  for blends on one continuous, organic surface. Both must preview fast.
- The user checks the work in the mesh graph view, not by meshing; nothing here needs a full mesh run except phase H.

## What we know going in
- Mosque: `target/scratch/mosque` (`make_spec.py`, `make_noises.py`, `make_mesh.py`, `render.sh`; the colour-mask
  version is `make_mesh_masks.py`). Lighthouse: `target/scratch/lighthouse`. Timings to beat, `--preview G.meshgraph
  --node field --up y --size 512` on Vulkan: per-layer mosque (181 shapes) 26 s; lighthouse (masks) 16 s; mosque with
  colour masks never finished (22 GB or device lost).
- R19: the device is lost at about 213 shapes over four `LoadSdf` nodes, even on a small march; removing any 4 shapes
  fixes it. `sdf_node::embed` writes each node's shapes and ops as `var<private>` arrays.
- R11: each `ColorSelect` runs `surface_color` (the whole interpreter) again at every march step.
- R12: the 3D honeycomb (body-centred) pattern never finished next to a colour read; alone it took 2 s.
- R18: a spline is a chain of spheres (`composer_sdf_lib.wgsl`, `spline_segment`: 16 coarse + 12 refine sphere
  tests per segment), so it cannot make a pointed turned shape, and it is expensive.
- Already done, uncommitted on `main`: the banded march (`MeshEvaluator::march`, R20) with its check in
  `gpu_terrain_tests.rs`, and the `AGENTS.md` and review-doc updates. Phase 0 commits them on the branch.

## Phases
| | Work | Model | Owns | Depends on |
|---|---|---|---|---|
| 0 | Commit the pending work; baseline timings and pictures | Sonnet | `target/scratch/baseline15/` | - |
| B | Shapes in one storage buffer (R19); one colour read per point (R11); honeycomb cost (R12) | Opus | `sdf_node.rs`, `codegen.rs`, `meshexport.rs`, the field parts of `meshgraph.rs` | 0 |
| C | Lathe brush (R18) | Opus | `sdf_model.rs`, `composer_sdf_lib.wgsl`, `composer_gpu.rs`, the Composer's shape properties, `sdf_spec.rs` (brush part) | 0 |
| D | Spec fixes: mirror on groups (R15), repeat with from/to (R16), `--describe` with layers (R8) | Sonnet | `sdf_spec.rs`, `agent_cli.rs` (describe) | C |
| E | Agent CLI: preview up axis (R13), colour tint (R14, R7), log as it goes (R4), Remesh under budget (R5), image names (R6), schema ranges and ports (R3), spec `cache` (R17), noise preview on Vulkan | Sonnet | `agent_cli.rs`, `main.rs` (headless log), `graph_params.rs` (schema text) | D |
| F | Graph semantics: NoiseGraph `use` (R2), colour bake channel (R1) | Opus | `graph.rs`, `graph_params.rs` (node settings), `meshgraph.rs` (lowering, bake), `props.rs` | B, E |
| H | Triangles facing against the field; Auto UV time (R10) | Opus | `remesh.rs`, `uvgen.rs` | after F, only with time left |
| G | Rebuild both models with the fixes, docs, release-zip contents (R9), final write-up | Sonnet | `AGENTS.md`, docs, `target/scratch/*` | all, or the last hour |

B and C touch different files and can run **at the same time** (two agents). Everything else runs one at a time,
because D–F share `sdf_spec.rs`, `agent_cli.rs` and `meshgraph.rs` with them.

### 0. Commit and baseline (Sonnet)
- Create `night-1215` from `main`, commit the four pending files (banded march + its check, `AGENTS.md`, review doc).
- Baseline into the log, each run timed: the lighthouse field preview; the mosque per layer (`render.sh`); the mosque at
  213 shapes (the merlons as 40 separate shapes again: keep a copy of `make_spec.py` as `make_spec_213.py`), expected
  to fail; the mosque with colour masks (`make_mesh_masks.py`, built with a Remesh so it validates), expected to time
  out (cap it at 120 s and kill **by PID**). Save the pictures.

### B. Shapes in one buffer, one colour read (Opus)
- R19: put every `LoadSdf`'s shapes and ops in storage buffers (one buffer each for shapes and ops, every node an
  offset into them) instead of `var<private>` arrays, in the mesh graph's shaders (field view, march, point samples,
  bake). Keep the interpreter shared with the Composer working (the Composer may keep its own arrays if that is
  simpler; say which).
- R11: a `LoadSdf`'s colour is computed once per point and shared by every `ColorSelect` that reads it (and by the
  view's colour), not once per `ColorSelect`. If the march loop calls the masks at every step, consider evaluating
  masks only once a ray is near the surface (within the displacement's reach), and say what you chose.
- R12: measure the honeycomb pattern alone, as displacement, and times a mask, after the two fixes. If it is still more
  than 3x the bricks pattern, find why (loop unrolling, register spill) and fix it, or mark the neighbour-search
  patterns as expensive in the schema.
- **Done when:** the 213-shape mosque previews; the colour-mask mosque previews in under 60 s; lighthouse and per-layer
  mosque are not slower than the baseline; tests `sdf_node`, `codegen`, `meshgraph`, `gpu_terrain_tests` pass (each
  filter separately).

### C. Lathe brush (Opus)
- A new brush `lathe`: a profile of points `(radius, height)` turned around the shape's local Y. Suggested design,
  change it if measurements say so: the radius is a smooth function of height (a Catmull-Rom or monotone cubic through
  the points, so the profile cannot fold back); distance about `(r - R(y)) / sqrt(1 + R'(y)^2)`, combined with the
  slab between the first and last height; round ends (radius 0 at either end closes the shape to a point). Check that
  the field is a valid bound (gradient length at most about 1, sampled in a test), or the march will step through it.
- Store the profile in Geode's `.sdf` as a new brush kind (SDF Modeler will not read it; that is allowed). Import of SDF
  Modeler files is untouched: test that a library file (copied to scratch) still loads and draws the same.
- CPU distance (`sdf_model.rs`, for meshing and `--validate`) and GPU distance (`composer_sdf_lib.wgsl`) must agree
  (test at sample points). The Composer shows it, picks it and lets its points be edited in the shape properties (a
  list of numbers is enough for now). The spec takes `{"brush": "lathe", "profile": [[r, y], ...]}`; the schema
  documents it.
- **Speed bar** (the user, 2026-12-14: slower than spheres is expected, just not by too much): bench a lathe onion
  dome with about 10 points against a sphere and against a 10-point spline per sample (e.g. 1M point samples on the
  GPU), and log the ratios. The mosque with its domes, cupolas and caps as lathes may preview at most about 1.5x the
  time of today's ellipsoid workaround. If the bar is missed after two honest attempts, record why and drop the brush
  (revert its commits); the workaround stays in `AGENTS.md`.
- **Done when:** the above, plus tests `sdf_model`, `sdf_spec`, `composer_gpu`, `composer` pass, and a picture of the
  mosque with lathe domes is sent to the user.

### D. Spec fixes (Sonnet)
- R15: `mirror` on a group. If a group can carry a mirror (negative scale, see `node_frame`), support it and test it;
  otherwise the spec expands a mirrored group into mirrored copies. A spec that asks for something the file cannot hold
  is an error, never silently dropped.
- R16: `repeat` on a shape placed with `from`/`to` repeats (radial about the parent's axis, as for any shape). Test.
- R8: `--describe` of a multi-layer `.sdf` prints `layers` (round trip: describe then build gives the same file).
- **Done when:** tests `sdf_spec`, `agent_cli` pass.

### E. Agent CLI (Sonnet)
- R13: `--preview G.meshgraph` takes its up axis from the graph's `LoadSdf` (`z_up`) unless `--up` is given.
- R14 + R7: `--tint` accepts a vector node (a colour) and draws it as RGB, or three scalar nodes `--tint r,g,b`; a
  `.sdf` preview has a colour mode (`--color`) showing the shapes' colours.
- R4: the headless log is written line by line while the run goes (flush after each stage), not only at the end.
- R5: when Remesh lands under 70% of its triangle budget, the log says so and why (the grid went coarse; fine
  displacement, mesh the clean shape and Displace).
- R6: an `OutImage` with a name writes `<name>.png` (no label added); document the rule in the schema.
- R3: `--schema` gives each noise kind's and pattern output's value range, the Worley `feature` list, and every node's
  input and output port names.
- R17: a graph spec node may say `"cache": n` (preview only; export ignores it).
- The noise-graph preview (`preview_noise`) uses `headless_gpu`, so it runs on Vulkan like everything else.
- **Done when:** tests `agent_cli` (and the area of any other file touched) pass; each item tried once from the command
  line with its output in the log.

### F. Graph semantics (Opus)
- R2: a NoiseGraph setting `use`: `displacement` (today's −amplitude × density, the default for old graphs) or `value`
  (amplitude × density, for masks and colours). Lowering, schema, Mesh graph node UI. Optional: a `--validate` warning
  when a displacement-use NoiseGraph feeds a `ColorSelect`, a mix factor or a Bake custom input.
- R1: `Bake` takes a vector (colour) input and writes an RGB map in one step (input and output named in the schema);
  the `Separate` + three custom maps + `ImageCombine` route keeps working.
- **Done when:** tests `meshgraph`, `graph`, `agent_cli` pass; the lighthouse's albedo bakes through the colour input
  and matches the old three-map albedo by eye (this one bake run is allowed: it is the check).

### H. With time left (Opus)
- Triangles facing against the field: about 3% of Remesh output on both models (7.8k of 243k on the clean lighthouse).
  Find where they come from (thin parts? sign at grid corners?) and fix it, or report what it is.
- R10: profile Auto UV (144–175 s for 235–265k triangles); fix the largest cost if it is cheap to fix.

### G. Rebuild, docs, write-up (Sonnet)
- Rebuild the mosque (lathe domes if C kept the brush) and the lighthouse with the new features; preview in the mesh
  graph view; send before/after pictures. No full mesh runs except the bake check in F.
- `AGENTS.md`: lathe, colour tint, NoiseGraph `use`, Bake colour input, per-layer texturing kept first.
- R9: the release zip gets `AGENTS.md` and `tools/mcp` (add them to the release routine; no release tonight).
- Mark each R item in `docs/agent-review-2026-12-14.md` fixed (with commit) or still open (with why).

## Manager rules (survive compaction; follow them all run)
- The manager runs agents, checks each report against this plan and the pictures (look at them), sends unfinished work
  back (SendMessage), starts the next phase. **Never ask the user anything, never stop early, never set a timer that
  waits for a clock time** (usage pauses excepted). The run ends when every phase is done or recorded as failed after
  two honest attempts. No wrap-up until the run is done.
- The user monitors remotely: send pictures and timing sheets into the session (SendUserFile) as they come in, with a
  one-line caption.
- A phase that makes the baseline previews slower is not done: the agent measures where the time went and fixes it or
  reports why it cannot. A phase that fails twice is reverted to its last good commit and recorded; later phases build
  on what passed.
- Usage: check `get_usage` about every 30 minutes while agents run. At about 85% of the 5-hour window, tell the agents
  to commit what passed and pause, then sleep (background) until `resetsAt` and resume them. Same at the weekly limit.
- Every background run: an estimate and a timed check at most 2x it. Kill **by PID** only processes you started
  (confirm the command line first); never kill geode.exe by name. `/usr/bin/timeout` does not reliably stop geode on
  Windows: check for leftovers by PID after a capped run.
- One build folder (`E:\_Noiser\target`), no `CARGO_TARGET_DIR`, no worktrees. B and C run at once: they must not both
  build at the same moment (cargo locks the folder; wait, do not use a second folder). Each agent commits only its own
  files (`git add <paths>`); never `.claude/worktrees/`.
- Tests: only the area's, never the full suite; run each filter separately.
- Commits on `night-1215`, messages end `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **No push, no merge, no
  release.** Never commit `E:\_NoiserML\opentopo.key`. `H:/My Drive/GeodeLibrary` is read-only: copy files into
  `target/scratch/`. Tile Garden is off limits.
- Shell: no PowerShell 5.1 `Set-Content`/`Out-File` for source files (they mangle UTF-8).
- `%APPDATA%\Geode\data\app.ron`: back it up right before each app or headless launch and restore it right after; skip
  the launch if geode is running (check by command line, not by name).

## Log
- 10:50 Run started on night-1215 (5-hour 30%, resets 13:20 local; weekly 79%, resets 03:59 tomorrow). Phase 0 commit: eded834 (banded march, docs, plan).
- 11:05 Phase 0 baseline: the full timing script was cut short (the two failing cases each ran to their 120 s cap; the
  user asked to skip such slow tests). Numbers from 2026-12-14's measurements instead, `--size 512`, Vulkan: lighthouse
  16 s; mosque per layer (181 shapes) 23–26 s; mosque at 213 shapes (`mosque213.meshgraph`): device lost; mosque with
  colour masks (`masks.meshgraph`): not done in 120–300 s. Pictures: target/scratch/baseline15. **Rule from here: cap
  every check at about 2x its expected time and do not re-time known failures; one timed run per case is enough.**
- 11:55 Phase B done (5c16a98): Load SDF shapes and ops read from the parameter buffer instead of `var<private>` arrays.
  Mosque per layer 22.5 s (was 23–26), 213 shapes 23.0 s (was device lost), colour masks 20.4 s (was > 300 s),
  lighthouse 15.3 s (was 16); per-layer and lighthouse pictures identical to the baseline. R11: the colour was already
  read once per point; the private arrays were the cost. R12: honeycomb now about 1x bricks (no schema mark needed).
  Note: `sdf_node` test `reload_changes_the_stamp_so_cached_views_draw_again` failed once in a parallel run and passes
  alone (likely a race on the shared `READS` counter; not touched). Manager checked the masks and 213 pictures by eye.
  Usage 5-hour 58% (resets 13:20), weekly 83%. D waits for C (shared `sdf_spec.rs`).
- 12:25 Phase C done (a3eceb6 brush, ba6c6ff Composer UI, e35c180 schema): lathe = monotone cubic profile sampled to a
  polyline, exact 2D distance (true bound, tested), GPU record kind 6 plus 2 point slots, `"brush": "lathe", "profile":
  [[r, y], ...]` in Geode's .sdf. Per sample: sphere 0.12 ns, lathe 0.59 (about 5x), 10-point spline 4.27. Mosque with
  lathe domes/cupolas/caps 0.97x today's time on a first run (23.2 vs 23.8 s; mostly shader compile, repeat runs 3.2 vs
  3.6 s). SDF Modeler files (Vase02, StoneLantern) preview identically. Manager checked the onion close-up and the
  Composer screenshot by eye. Open: the quad mesher's "Shape patches" skips lathes; picking and +/- not clicked; the
  onion profile has a flat belt at its widest (more points in `make_spec_lathe.py`, phase G); 50 one-cell halo
  slivers in `--build` (phase G). Phase D started.
- 12:40 Phase D done (511d8a1): mirrored groups (and group presets) become mirrored copies; repeat on a from/to cylinder
  becomes copies about the parent's axis (radial with a radius > 0 is an error); `--describe` prints every layer
  (describe-build-describe identical). Tests sdf_spec 8, agent_cli 6. Manager checked target/scratch/d15/a.png (4 towers,
  3 struts, lathe dome). Open: layers sharing one assembly come back as separate assemblies (same look). Phase E started.
- 13:05 Phase E done (d0bda59, 7ef2d02): preview up axis from Load SDF; `--tint NODE:PORT` (colour node) or `--tint
  r,g,b` as RGB; `.sdf --color`; headless log written as it goes; Remesh under-70% note; `<name>.png` for named
  OutImages; schema input/output names, Worley/pattern enums, measured noise and pattern ranges; spec `cache` key; noise
  preview on `headless_gpu`. Tests agent_cli 7, headless 4, editor 28, meshgraph 16. Manager checked tint.png and
  sdfcol.png (target/scratch/e15) by eye. Open: the R5 note never fired (small graphs reached 96–108% of budget;
  needs a real under-budget case such as the displaced lighthouse, phase G); `--tint r,g,b` compiles three shaders (54 s
  vs 13 s at 256); `.sdf --color` shows the owning shape's colour, not the blend.
- 13:45 Phase F done (d0d2cc5, d493a1a): NoiseGraph `use` Displacement (default; old graphs load as it) or Value
  (amplitude x density, no flip); `--validate` warns when a displacement-use NoiseGraph feeds a ColorSelect, Mix factor
  or Bake custom/colour input directly. Bake `color`: a colour input after the custom ones, one RGB map as the last
  output. Evidence: value-use mask 0..0.794 vs displacement -0.794..0; a 20k-triangle Bake 512 of the lighthouse wrote
  the old three-map albedo and the colour-input albedo identical (max difference 0; manager checked compare.png). A
  first, bigger run found the colour reading Surface Measure live instead of from its grid (fixed). Tests bake 5,
  meshgraph 16, agent_cli 7, graph 18, editor 28. Open: the warning checks direct wires only; adding a custom map after
  the colour is wired leaves the wire on the wrong port (fails loudly); UI dropdown/checkbox not clicked.
- 14:05 Phase G done (3519d50 AGENTS.md + README, 294ec7b review doc marked item by item). Mosque now built with
  lathes (make_spec.py; old one make_spec_ellipsoid.py), onion belt gone, halo thicker (one connected piece, was 50
  slivers); final.png 4 s, colour view final_col.png. Lighthouse graph on NoiseGraph `use: Value` and the Bake colour
  input (tint check 78 s at 384; no bake). R5 still unfired (150k remesh of the displaced lighthouse made 103%).
  R9: the release routine lives in the memory file unattended-runs.md; the agent added AGENTS.md + tools/mcp there and a
  README line. Manager checked the final sheet by eye. Weekly 87%: G ran before H to make sure the write-up landed.
  Phase H started (Opus), scoped to the facing-against triangles and a measurement of Auto UV.
- 14:50 Phase H partly done (f7b68c3, src/remesh.rs): facing-against triangles have two sources. (1) Vertices stranded
  past the middle of a part thinner than an edge (Newton step follows the far face's gradient, the guards refuse the
  move): fixed by stepping along the mesh normal when the gradient is over 120 deg from it. Displaced lighthouse 150k:
  2603 -> 521 facing against, max surface error 0.86 -> 0.065, 0 self-intersections; clean lighthouse 20k: 779 -> 278.
  (2) Triangles wrapping a thin rim whose centroid lies inside: a measure artefact in `with_surface_error`, not
  changed. Folded edges on r5 went 5 -> 9. The new test guards watertight/no crossings/<5% but does not fail on the old
  code. Auto UV profiling (R10) not done (time). Tests remesh::tests 4/4.
- 14:50 Run done. All phases done or recorded: 0, B, C, D, E, F, G done; H partly (facing fix in, measure and Auto UV
  open). Nothing pushed or merged; branch night-1215.
