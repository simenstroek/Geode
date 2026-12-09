# Unattended run plan: Spline Tree (written 2026-12-09, branch `night-1210` from `main` at f5e291b)

The Spline Tree node landed in night-1209 (`src/spline_tree.rs`, design and as-built notes in `docs/spline-tree-plan.md`,
pictures in `target/scratch/tree/`). This run takes it further.

## The user's goals (2026-12-09)
1. **Closer to real trees:** find references of real trees and get a closer visual match with the presets.
2. **A shape input that the roots wrap around:** an SDF input, for example a rock or a ledge, that the roots follow.
3. **Ivy from the same input:** ivy that climbs that shape.

## The user's answers
- **References:** agents may download freely licensed photos (Wikimedia Commons) into `docs/tree-refs/` (gitignored), with
  the source link, author and licence of each.
- **Ivy:** a preset of Spline Tree, not a separate node. It grows over the shape input.
- **Ivy leaves:** none in this run. Vines only: stems that cling to the surface and branch.

## Known from night-1209 (fix in passing)
- Many twig tips end in small pin-like stubs.
- The trunk's round base sits a little below y = 0.
- Pine and Aspen look sparse without leaves (the 4000-segment cap may be what limits them).
- Quad Mesh cannot take the tree, because it reads `.sdf` files only. Not a goal of this run.
- The preset dropdown and per-level sliders compile, but were never opened in the app.

## Phases
| | Work | Model | Depends on |
|---|---|---|---|
| 0 | Reference photos and proportion notes | Sonnet | - |
| 1 | Shape input; roots wrap around it | Opus | - (runs beside 0) |
| 2 | Presets matched to the references; the known rough spots | Opus | 0, 1 |
| 3 | Ivy preset | Opus | 1 (after 2, same file) |
| 4 | App check, speed, demo graphs | Sonnet | 2, 3 |
| 5 | Portable file paths (absolute + relative) | Sonnet | 1 (meshgraph.rs) |
| G | Final check and write-up | Sonnet | all |

### 0. References (Sonnet; owns `docs/tree-refs/`, `docs/tree-refs.md`)
- Download from Wikimedia Commons only, freely licensed (CC0, CC BY, CC BY-SA, public domain). **Bare winter trees, whole
  tree in frame, side view, standing alone** show the branching best. 4-6 photos per preset: Ash (Fraxinus excelsior),
  Aspen (Populus tremula / tremuloides), Oak (Quercus robur, open-grown), Pine (Pinus sylvestris, and a young excurrent
  one), Willow (Salix babylonica, weeping), Bush (Corylus avellana or similar multi-stem shrub), Cactus (Carnegiea
  gigantea, saguaro). Also 3-4 photos of roots over rocks (e.g. trees on boulders, mangrove or fig roots) and 3-4 of ivy on
  walls, rocks and trunks (Hedera helix, bare stems where visible).
- Add `docs/tree-refs/` to `.gitignore`. Keep `docs/tree-refs.md` (committed): per photo the file name, page link,
  author, licence.
- **Proportion notes** per species in `docs/tree-refs.md`, measured on the photos (pixel ratios): trunk height to first
  big limb / total height, crown width / height, trunk diameter / height, number of first-order limbs, their angle from
  the trunk at the base and how it changes up the tree, droop, how far the trunk goes (excurrent: to the top; decurrent:
  splits), twig density. For roots: how they hug and drape the rock. For ivy: stem spacing, how it branches and fans,
  how straight it climbs.

### 1. Shape input (Opus; owns `src/spline_tree.rs` and its new submodules, the node's plumbing in `graph.rs`, `codegen.rs`, `meshgraph.rs`, `editor.rs`, `agent_cli.rs`)
- **A second input port, "Shape"**: any field (Load SDF, primitives, Landscape, a noise graph). With nothing connected,
  the tree behaves as now.
- **First find out how the CPU generator can read that field.** The tree is generated on the CPU, and graph fields are
  evaluated on the GPU. Likely way: bake the input field into a 3D grid on the GPU around the tree's box (the way Remesh
  or Surface Measure sample a field), read it back once, and let the generator sample the grid (distance and gradient).
  Cache the bake by the input's hash. Write the decision and its cost into the plan log before building it.
- **Roots wrap the shape:** each root grows step by step. Near the shape it follows the surface: it moves along the
  tangent, pulled down by gravity, and stays one root radius off the surface (project back to d = radius each step), so
  it drapes over edges and into cracks. Off the shape it goes down into the ground as now. Where the trunk stands on
  the shape, the base sits on the surface below it (and fixes the "base below y = 0" item).
- The tree's field and the shape stay separate outputs: the user unions them in the graph if wanted.
- Tests: a root on a sphere or box stays within a set distance of the surface along its length; no root point inside the
  shape; same seed same tree; no shape = the old tree. Pictures: a tree on a boulder (sphere + noise), a tree on a ledge
  (box), with the shape shown.

### 2. Presets matched to the references (Opus, after 0 and 1; owns `src/spline_tree.rs`)
- **A comparison sheet tool:** each preset rendered from the side as a silhouette, next to 2-3 reference photos of its
  species at the same height, plus the measured proportions of both. Look at it after every change.
- Add generator controls only where a preset cannot match without them, for example: crown envelope (where the branches
  stop), excurrent vs decurrent trunk (the trunk continues to the top or splits into limbs), branch angle changing up the
  tree, trunk lean, more twigs per segment budget. Keep old graphs working (serde defaults equal the old behaviour).
- Fix the known rough spots: twig tip stubs, the base, sparse Pine and Aspen (raise the segment cap if the speed allows:
  measure the field view and Remesh time before and after).
- Willow is also checked next to the user's `H:/My Drive/GeodeLibrary/SDFs/Trees/Willow01.sdf` (read-only).
- Done when each preset's measured proportions are within about 20% of its references' and the sheet reads as the
  species at a glance. Write which ones still do not, and why.

### 3. Ivy preset (Opus, after 2; owns `src/spline_tree.rs`)
- A preset "Ivy" with a grow mode that climbs the shape input: stems start at seeded points at the foot of the shape (or
  on it), grow along the surface with an upward bias, stay one stem radius off it, branch sideways and fan out, and stop
  at a length or where the surface ends (an overhang, the top). Stems avoid running on top of each other.
- Controls: number of starts, climb bias, wander, branching, stem radius, length. Flow output works as for trees (0 at a
  start, rising along the stems).
- With no shape connected, ivy creeps over the ground plane.
- Tests: stems stay within a set distance of the surface; none inside it; same seed same ivy. Pictures: ivy on a wall
  (box), on a rock, on a column, and on a Spline Tree trunk (the tree's own field fed into the Shape input).

### 4. App check, speed, demo graphs (Sonnet, after 2 and 3)
- Open the node in the app (screenshots with `tools/screenshot.ps1`, never clicking): the preset dropdown, the
  per-level sliders and the Shape port. Fix what is broken or unclear.
- Speed: field view frame time and Remesh time for each preset and for ivy on a rock; write them down.
- Demo graphs in `target/scratch/tree-demo/` (not the library): a tree on a boulder, ivy on a wall, an oak with flow
  noise bark.

### 5. Portable file paths (Sonnet; after phase 1 releases `meshgraph.rs`; from the user's idea 2026-12-09)
- Every saved path to another file (Load SDF, Quad Mesh, Scatter, landscape stamps and heightmaps, any node with a file
  setting; mesh graphs, noise graphs, landscapes, composer files) is stored twice: the absolute path as now, and a path
  relative to the saved file's own folder (`file_rel`, serde default empty, so old files load).
- On load, use the absolute path if it exists, else the relative one, else (old files) a fallback: find the longest tail
  of the absolute path that exists under the saved file's library root (e.g. `G:/My Drive/GeodeLibrary/SDFs/X.sdf` saved
  in `H:/My Drive/GeodeLibrary/Mesh Graphs/` resolves to `H:/My Drive/GeodeLibrary/SDFs/X.sdf`). Say in the log which
  path was used when it was not the absolute one.
- Saving writes both again, so a library moved to another drive or machine heals itself on the next save.
- Tests: save in one folder, move the folder, load: the file is found by the relative path; an old file with a wrong
  drive letter is found by the fallback; a path on another drive than the saved file keeps only the absolute path.
  Library files are read-only: test on copies in `target/scratch/`.

### G. Final (Sonnet)
- One exe from HEAD; all spline_tree, sdf_model, agent_cli tests; the comparison sheet and every picture regenerated;
  "State at the end" in this file and the as-built notes in `docs/spline-tree-plan.md`.

## Manager rules (survive compaction; follow them all run)
- The manager runs agents, checks each report against this plan and the pictures (look at them), sends unfinished work
  back (SendMessage), starts the next phase. **Never ask the user anything, never stop early, never set a timer that waits
  for a clock time** (usage pauses excepted). The run ends when every phase is done or recorded as failed after two honest
  attempts. No wrap-up until the run is done.
- At most two Opus agents at once.
- Usage: check `get_usage` about every 30 minutes while agents run. At about 85% of the 5-hour window, tell every agent
  to commit what passed and pause, then sleep (background) until `resetsAt` and resume them. Same at the weekly limit.
- Every background run: an estimate and a timed check at most 2x it. Kill **by PID** only processes you started; never
  kill geode.exe by name.
- One build folder (`E:\_Noiser\target`), no `CARGO_TARGET_DIR`, no worktrees, no copies of the repo built into target.
  File ownership as listed per phase; each agent commits only its own files (`git add <paths>`).
- Tests: only the area's (`cargo test --release spline_tree`, `sdf_model`, `agent_cli`, ...), never the full suite.
- Commits on `night-1210`, messages end `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **No push, no merge, no
  release.** Never commit `E:\_NoiserML\opentopo.key` or the downloaded photos. The SDF library
  (`H:/My Drive/GeodeLibrary`, renamed from NoiserLibrary) is read-only. Tile Garden is off limits.
- Downloads: only freely licensed images from commons.wikimedia.org / upload.wikimedia.org, into `docs/tree-refs/`.
- `%APPDATA%\Geode\data\app.ron`: back it up right before each app or headless launch and restore it right after that
  run ends (never from an older copy: last night an hour-old copy was put back).

## Log
- 08:29 Run started (5-hour 74%, resets 10:00; weekly 72%). Phases 0 (Sonnet) and 1 (Opus) started. The user monitors remotely: send progress pictures into the session.
- 08:31 The user: this run may use up the weekly limit (they have a reset to use before it expires tomorrow). Pause only at the 5-hour window.
- 08:35 Phase 1 decision: the Shape input is baked in `meshgraph::field()` before the tree's shader compiles (the LoadSdf snap block's place): the shape cone gets its own evaluator, `distances()` on a grid in tree units around the trunk (x,z +-(root reach), y from -(height+reach) to +height/2, about 1.5M points, one pass, distance only), stored as a `GridBake` in `cache.grids` keyed by the shape cone + the box, and set on the node (`#[serde(skip)]`) so `tree()` grows against it (its cache key gets the grid's hash). Placement (fit) comes from the shape-less tree, so wrapping does not refit. codegen walks only port 0 of the tree, so the shape is not compiled into the tree's shader. Est. cost: one shader compile of the shape (cached) + ~1.5M points (~0.2-1 s, 6 MB read back), only when the shape or the tree's box changes; the CPU then trilinearly samples it (gradient by central differences). Ground: with a shape connected there is no floor; the shape is the ground (union a plane into it for roots that spread on the ground). Roots that never come near the shape are grown exactly as before.
- 08:49 Phase 0 done (Sonnet): 45 photos in docs/tree-refs/ (Ash 6, Aspen 5, Oak 6, Pine 7, Willow 6, Bush 3, Cactus 6, roots 4, ivy 5), docs/tree-refs.md committed, sheets docs/tree-refs/sheet_<preset>.png. Aspen/Bush weak: no bare solitary aspen or whole hazel on Commons.
- 08:49 5-hour window 89%: phase 1 and the compare-tool agent told to pause; resume after 10:00.
- 08:50 Sonnet (comparison sheet): paused for usage before writing tools/tree_compare.py; done so far: target/scratch/cmp.exe copied, refs/specs/OBJ extents read (Y up, trunk base near y=0). Plan: own PIL/numpy side silhouette from the OBJ.
- 08:50 Phase 1 paused for usage. Landed: bbe1316 (Shape port, bake, wrapping roots, base on the surface, tests: wrap a boulder and a ledge, none inside, same seed, far shape = no shape; no shape byte-identical to before) and the cone fix. Measured bake: 88x202x88 grid in 0.8 s. Pictures in target/scratch/tree1 (boulder.png, boulder_long.png; ledge running). Next: roots that reach an edge must turn down and follow the side (one ran straight off in boulder.png), drape most of the way down, and split into thinner strands (refs: sheet_roots-on-rock.png); then the ledge picture.
- 09:50 The user: use the library's rockisland.meshgraph (read-only) as a shape to put the tree on (irregular, see roots wrap it); maybe bias root placement by curvature.
- 10:08 Sonnet: tools/tree_compare.py committed; sheets in target/scratch/cmp/ (sheet_<preset>.png, overview.png) from cmp.exe, 5 min for 7 presets (--reuse re-measures existing OBJs).
- 10:08 Manager: compare tool done (eb9520e). Common gaps: crowns too narrow, first limbs too high, trunks too thick. Not measured but the biggest visual gap (sheet_Oak): real crowns have many more levels of fine twigs; phase 2 must find a way to many more, thinner twigs (segment cap, a cheap twig level, or a twig-density control).
- 11:36 Phase 5 done (Sonnet): src/portable.rs works on graph JSON (file/path fields of every node get <field>_rel on save; load: absolute, else relative, else longest tail under the file's parent folders; logged to stderr). Hooked into mesh graph / noise graph / landscape save+load, headless, agent_cli. 4 portable tests pass incl. RockIsland (G: -> H:).
- 11:44 Phase 1 done (Opus). Commits bbe1316 f246875 8196e3d 46066c3 4377c04 43f593a 3b205f1 dd259c6 00e3cb4. Shape port: baked on the GPU round the tree (1.5M points; 0.8 s boulder, 4.4 s RockIsland's 7-octave noise; cached), roots wrap one radius off it, drape (root_drape 2), split into strands (root_splits 3), drift into grooves (root_grooves 0.5: the references show roots in creases and hollows; it acts as a gentle sideways drift toward where the surface falls away, not as a per-step pull), bend no tighter than 3 radii, end when they circle or stall, get too thin (6% of the trunk radius) or leave the bake; roots end in a short point. Base stands on the surface. No shape: same tree as before except root tips are now points. Tests: 11 spline_tree (boulder, ledge, groove, far shape = no shape, z-up frame), agent_cli. Pictures target/scratch/tree1: boulder_long.png, ledge.png, island.png (RockIsland copy, path fixed), island_alone.png (the island's flat facets are its own field), oak_plain.png. Left: twig-tip stubs (twigs thinner than a mesh cell; phase 2), roots do not avoid each other (they bunch in a shared crease), a strand thinner than the mesh cell can still break into dots.
- 11:45 Manager: phase 1 done (bbe1316..00e3cb4), phase 5 done (db1c00a, 2b1a510). Phase 2 started.
- 12:10 Phase 2 baseline (seed 1, old presets): Remesh 150k triangles: Oak 37.4 s, Pine 37.9 s; 110-462 segments, grid lists 15-29 per listed cell (most 134). The app's --bench-busy is vsync-bound (58 fps either way), so list length per cell stands in for the field view's cost.
- 12:40 Phase 2 step 1 (f1c621a): new Level controls angle_tip (angle change toward the parent's tip) and whorl (children per node); 5 branch levels; at the segment cap every parent gets an even share; twig_radius (default 0.005 x the tree's size): branches keep at least it to their tips and thin twigs shorter than 6 radii are dropped (the pins). At 0.0033 x H the 150k Remesh broke twigs into dashes; at 0.005 they hold. Grid lists use the widest blend from each segment on (not the trunk's for all): about half as long, grid test still exact. Presets retuned to 800-1600 segments: Remesh 150k now 46.5 s for Oak and Willow (+25%), lists 25-37 per listed cell (most 125-230). A 48-cell grid shortened lists by a third but doubled the data (Bush 706k floats) and tripled grow time (180 ms): kept 32. Willow01.sdf is a pollard (thick flared bole, a few upright whips), no curtain: used for the bole and flare only; the curtain comes from the photos.
- 13:02 5-hour window 80%: phase 2 told to fix the fine Willow (no curtain at 600k / twig 0.0025) then pause; resume after 14:00 UTC.
- 13:05 Phase 2 (Opus) paused for usage. Commits f1c621a, 0c36c92, adbdaaa, plus a hover-text fix. 150k sheets (target/scratch/p2/round3/): all 7 presets within 20% of their references (Ash 0.38/0.75/0.06, Aspen 0.45/0.59/0.03, Oak 0.25/0.88/0.09, Pine 0.41/0.81/0.06, Willow 0.19/0.86/0.07, Bush 0.00/1.79/0.16, Cactus 0.39/0.26/0.06). 517-1583 segments; lists 28-38 per listed cell (most 189). The Willow with no curtain in p2/fine (600k, twig 0.0025) is the mesh, not the generator: dump_trees grows the same 1583 segments, curtain included, at 0.0025 and 0.005; the 600k Remesh drops twigs of 0.0025 x size. The fine set is being rerun at 600k with the default twig (0.005) into p2/fine, plus tree_<preset>.png shaded previews. Left: Remesh timing on the final presets, the fine-set check, the final report.
- 13:04 Phase 2 paused (f1c621a, 0c36c92, adbdaaa, 96ad0d2). On resume: explain why 600k drops twigs that 150k keeps as dashes (finer mesh should keep thinner tubes: check Remesh adaptivity/resolution), check the fine set, time Remesh, report.
- 13:38 Manager: phase 2 done (f1c621a, 0c36c92, adbdaaa, 96ad0d2); fine 600k shaded renders checked (Willow curtain present). Left for G/4: Remesh time on final presets, other seeds. Phase 3 (ivy) next after the 14:00 UTC reset.
- 15:00 Reset passed (weekly 86%). Phase 3 (ivy, Opus) started.
- 16:01 Weekly 90%. Order for the rest: finish ivy, then phase 4 and G merged into one Sonnet agent; commit everything before the weekly limit (pause at ~97%).
- 16:44 Phase 3 done (Opus): 94e62b3 57471e5 b1a7222. Ivy preset: 7 starts at the foot of the Shape, climb 0.6, wander 45, 18 shoots per stem, radius 0.012 x size, length 0.8 x size; stems one radius off the surface, ending at overhangs, tops, the box and each other; ground creep with no shape. Trees byte-identical. Pictures target/scratch/ivy (wall, column, rock, trunk, island). Left: ivy needs size about the host's to show on a big tree; a few start hooks in creases; island coverage patchy. Next: phase 4 + G in one Sonnet agent (weekly 91%).
- 16:55 Phase 4 + G (Sonnet). Tests on HEAD d80fe78: spline_tree 13 pass (2 ignored dumps), sdf_model 17, agent_cli 5, portable 5. App check by screenshots (`--select 0`): see "State at the end". Speed (150k triangles, whole headless run, exe from HEAD): see below.

## State at the end (2026-12-09, branch `night-1210`)

### What landed, by phase
- **0 References** (757f531, cd9a96b): 45 freely licensed photos in `docs/tree-refs/` (gitignored), `docs/tree-refs.md` with links, authors, licences and proportion notes. Aspen and Bush weak (no bare solitary aspen or whole hazel on Commons).
- **1 Shape input** (bbe1316, f246875, 8196e3d, 46066c3, 4377c04, 43f593a, 3b205f1, dd259c6, 00e3cb4): second port "Shape", baked on the GPU round the tree (0.8 s boulder, 4.4 s RockIsland, cached), roots wrap it one radius off, drape, split into strands, drift into grooves, end in a point; the base stands on the surface. No shape: the old tree.
- **2 Presets** (eb9520e tools/tree_compare.py, f1c621a, 0c36c92, adbdaaa, 96ad0d2): level controls `angle_tip` and `whorl`, 5 branch levels, `twig_radius` ("thinnest twig x size"), even share at the segment cap, shorter grid lists, tapered tips; all 7 presets within 20% of their references (150k sheets in `target/scratch/p2/round3/`).
- **3 Ivy** (94e62b3, 57471e5, b1a7222): preset Ivy, vines that climb the Shape input; controls starts, climb, wander, branching, stem radius x size, length x size; ground creep with no shape.
- **5 Portable paths** (db1c00a, 2b1a510): `<field>_rel` beside every file path; load tries absolute, relative, longest tail under the file's folders (`src/portable.rs`, 5 tests).
- **4 / G** (this commit): app check, speed, demo graphs, the Shape description text in the node's panel, this section.

### Controls added to the node
Shape input port; roots on the Shape: drape x length, strands, into grooves; per level: angle toward the parent's tip, whorl (children per node); thinnest twig x size; Ivy section (above); preset Ivy.

### App check (screenshots, no clicks; `target/scratch/g_ui_oak.png`, `g_ui_ivy.png`)
- Works: the panel opens for a tree with a Shape wired (Oak) and for Ivy; preset dropdown shows the name; per-level sections (Roots, Trunk, Branches 1-3) as collapsible headers; segment count; "Roots on the Shape input" sliders; the Ivy section replaces the roots/trunk/branch levels; the Shape port shows on the node. The viewport shows the tree and the wall with the ivy.
- Not checkable without clicks: the open dropdown list, the expanded level sliders.
- Unclear / rough: the panel text called every preset "a tree ... trunk and branch levels" (fixed: it now mentions Ivy and the optional Shape input); "bark frequency" is a drag box while neighbours are sliders; the window title shows "*" (unsaved) right after loading a graph file saved by a script (not looked into); `--window 1500x1300` is clamped to the screen.

### Speed: Remesh 150k triangles, whole headless run (compile, bake, grow, mesh, quality report), HEAD exe, final preset values
Ash 46.4 s, Aspen 43.7 s, Oak 45.3 s, Pine 47.9 s, Willow 48.5 s, Bush 50.3 s, Cactus 17.3 s, Ivy on a rock (116^3 bake 0.1 s) 63.1 s. At 600k the ivy on the rock took 237 s, on the wall 222 s, on the island 300 s. Field view frame time not measured (`--bench-busy` is vsync-bound, see the 12:10 log line).

### Demo graphs (`target/scratch/tree-demo/`, 300k triangles)
`tree_on_boulder`, `ivy_on_wall`, `oak_flow_bark` (flow x 0.6 + position into a Perlin, scale 5, 0.004 added to the distance; scale 14 and 0.012 made the branches into beads): meshgraph + png each.

### Left (open items from the logs)
- Phase 1: roots do not avoid each other (bunch in a shared crease); a strand thinner than the mesh cell can break into dots; root placement is not biased by curvature (the user's 09:50 idea).
- Phase 2: Aspen and Bush references are weak; other seeds not checked; the 600k Remesh drops twigs below about 0.0025 x size (a mesh limit, not the generator); Quad Mesh cannot take a tree (reads `.sdf` only).
- Phase 3: ivy size should be about the host's to show on a big tree; a few start hooks in creases; coverage of the island is patchy; no leaves (by design).
- Phase 4: field view frame time not measured; dropdown list and expanded level sliders not seen (need clicks).
- Preset values in the speed runs came from `target/scratch/p2/final/*.json`, not from the code's defaults (the same intended values).
