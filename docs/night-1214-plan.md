# Unattended run plan: deferred Composer renderer (written 2026-12-13, branch `night-1214` from `main` at 83ccf0c)

The SDF Composer viewport (`src/composer_gpu.rs`, `src/composer_view.wgsl`, `src/composer_layers.wgsl`,
`src/composer_reference.wgsl`) shades inside the ray march: lighting, matcap, colours, selection, occlusion and shadows
are all in the march's fragment shader. Raster passes (the reference model, layers drawn as meshes) write their own
targets, and the march composites them. This run splits it into a G-buffer and a lighting pass.

## The user's goals (2026-12-13)
- Deferred rendering: normal, depth, base colour written by the march and by the raster passes; shading afterwards.
- One place for shading and post effects, not one per render path.
- Easier to combine the ray march and raster passes; occlusion (SSAO) and shading after the geometry.
- **This is a modelling app, not a game engine.** The goal is a good-looking, fast view, not matching today's pictures.
  Accuracy of occlusion does not matter: if SSAO is cheaper (likely), it replaces the field occlusion for everything.
- A curvature pass (the mobile app has one).
- With time left before the user is back: jitter / TAA and upsampling (render below full resolution, reconstruct).

## What we know going in (measured this week, G2_Exp01 close up, 1000x1000)
- Whole frame 12.9 ms, orbiting (quarter frames) 6.4 ms, ambient occlusion off saves about 1.5 ms.
- **Register pressure decides speed.** Every extra copy of the shading code in the march shader slowed *the whole
  shader*: three call sites of `surface()` made frames 2x slower (31.8 ms), a register-stack colour pass 2x slower. A
  march shader that only finds the hit should be faster than today's. This is the first thing to measure.
- Marching scattered pixels (edge fallback in `fs_resolve`) costs more than a whole frame (20 ms): a few marching pixels
  hold up every pixel the GPU runs with them.
- Orbit edges are still ragged mid-move (`orbit_error`: ~1,440 pixels per 300k off by more than 24 with lighting).
- Layers drawn as meshes get no occlusion or shadows from each other, and cast none on marched layers (the field
  `map()` only holds the marched layers).
- Quarter frames are switched off while a reference model shows (the frame before does not keep its distances).
- Benches: `bench_composer_view` (GEODE_QUICK, GEODE_DIST=0.9), `bench_meshed_layers`, `orbit_error` (GEODE_MATCAP,
  GEODE_STEP), all `--ignored --nocapture`, in `composer_gpu.rs`.

## Assumptions
- Pictures may change; judge them by eye (sharp, clean edges, no dither, readable form), side by side with today's.
- The field occlusion goes if SSAO looks fine and is cheaper; field shadows stay only if they are worth their cost
  (measure; the user may switch shadows off anyway).
- The mobile app (`android-spike`) is not changed (read its curvature only). The Noise graph field view
  (`raymarch.wgsl`) and the mesh view are not touched.
- No new dependencies.

## Phases
| | Work | Model | Depends on |
|---|---|---|---|
| 0 | Baseline: timings and a few pictures of today's renderer | Sonnet | - |
| 1 | G-buffer march + lighting pass | Opus | 0 |
| 2 | Raster passes into the G-buffer | Opus | 1 |
| 3 | SSAO for everything, curvature pass | Opus | 2 |
| 4 | Temporal sampling on the G-buffer | Opus | 3 |
| 5 | With time left: jitter / TAA and upsampling | Opus | 4 |
| G | Final check, app screenshots, write-up | Sonnet | all, or when the user is back |

All phases after 0 own the same files (`composer_gpu.rs`, `composer_view.wgsl`, `composer_layers.wgsl`,
`composer_reference.wgsl`, the view parts of `composer.rs`, `toolbar.rs` for the menu): **one Opus agent at a time.**

### 0. Baseline (Sonnet; owns `target/scratch/baseline/`)
- Timings into the log: `bench_composer_view` quick and `bench_meshed_layers` at GEODE_DIST 0.9 and 1.8, `orbit_error`
  with GEODE_MATCAP 0 and 5 (G2_Exp01, copied from the read-only library into scratch).
- A handful of pictures of today's view to compare by eye later (not a pixel test): G2_Exp01 with lighting, with the
  chrome matcap, with one layer meshed; an orbit frame mid-move; Mug with the reference model. Short job.

### 1. G-buffer march + lighting pass (Opus)
- The march pass writes the G-buffer instead of a colour: distance along the ray (R32Float), normal (octahedral, or
  Rgba16Float), albedo (Rgba8Unorm or Rgba16Float), and flags (selected, tinted under a matcap, patch). Exact
  formats are the agent's call; measure bandwidth vs a fatter pass.
- Where the field taps go (gradient, occlusion, shadows, `surface_color`): **measure at least two splits** and keep the
  faster:
  a. march + gradient + colour in pass 1; occlusion + shadow + lighting in pass 2 (`map()` in the lighting pass);
  b. march only (distance) in pass 1; normal, colour, occlusion, shadow, lighting in pass 2.
  Write both timings in the log. The aim: whole frame below 12.9 ms. If neither is faster, keep the one that is no
  slower and say so. (Occlusion moves to SSAO in phase 3: do not spend time keeping the field occlusion fast.)
- Lighting pass: one full-screen pass, `light()` as today (matcap, rim, specular, environment, background, selection
  tint, reference composite for now).
- The coarse first pass, `drawn`/`history` picture reuse, thumbnails (`library::capturing`) keep working.
- Tests: composer_gpu, composer, sdf_node (update tests that pin exact pixels where the change is intended). Pictures
  side by side with the baseline: no visible regressions.

### 2. Raster passes into the G-buffer (Opus)
- Layer meshes and the opaque reference model draw into the same G-buffer with a depth test, before the march; the march
  ends at the raster depth (as `far` does today). One lighting path for all of them; `composer_layers.wgsl` and the
  reference's own colour targets go away.
- A see-through reference (opacity < 1): drawn forward over the lit picture with a depth test against the G-buffer's
  distance (deferred cannot blend it).
- Tests as above, pictures by eye; `bench_meshed_layers` not slower.

### 3. SSAO for everything, curvature pass (Opus)
- **SSAO** from the G-buffer distance and normals, for marched shapes, meshed layers and the reference alike (half
  resolution + a depth-aware blur is fine). Tuned to read well on G2_Exp01 and Mug, not to be physically right. If it is
  cheaper than the field occlusion and looks fine, the field occlusion is removed; the quality menu's "Ambient
  occlusion" switch then switches SSAO. Timing before/after in the log.
- **Field shadows:** measure their cost; keep them (on the switch they have) unless they no longer fit; meshed layers
  still do not cast them (write it down).
- **Curvature:** port the mobile app's screen-space curvature (`.claude/worktrees/android-spike/mobile/src/effects.wgsl`
  + `effects.rs`, read only; it lightens ridges and darkens creases from G-buffer normals and depth, not across depth
  steps, fading at silhouettes). A switch in the quality menu (or the lighting settings, whichever fits) with an amount;
  default on at a modest amount if it looks good on the test files. Works with lighting and with matcaps.
- Saved settings load (serde defaults). Comparison sheet: baseline vs SSAO vs SSAO + curvature, sent to the user.

### 4. Temporal sampling on the G-buffer (Opus)
- Quarter frames march a quarter of the G-buffer; the resolve reprojects G-buffer pixels (distance, normal, albedo,
  shadow) with the same agreement and on-surface checks as today; the lighting, SSAO and curvature passes then run on
  every pixel for the current view (re-lighting for free).
- Raster layers and the reference draw every pixel every frame, so **quarter frames stay on with a reference model**.
- Edge pixels (no guess holds): beat today's furthest-neighbour fallback without marching per pixel, e.g. a
  half-resolution march of edge tiles only, or depth-aware upsampling from the quarter frame. Keep only what looks
  cleaner mid-orbit without orbiting above 7 ms. Write each attempt and its numbers in the log.
- Tests: `an_orbit_fills_in_to_the_whole_picture`, the meshed-layer orbit check (loosen pixel limits only where the
  picture is better by eye). Orbit pictures side by side with the baseline's.

### 5. With time left: jitter / TAA and upsampling (Opus)
- **Upsampling:** march the G-buffer below full resolution (e.g. 0.5-0.75 per side) and reconstruct full resolution
  with depth- and normal-aware upsampling, lighting at full resolution from the upsampled G-buffer; raster layers stay
  full resolution. Compare against the existing "render scale" setting at the same cost.
- **Jitter / TAA:** sub-pixel jitter per frame, accumulate with reprojection and neighbourhood clamping, while still and
  while orbiting; it can replace or join the quarter-frame scheme. Aim: smooth edges when still, no ghosting or smear
  while orbiting.
- Each tried on its own, then together; keep what looks better at the same or lower frame time, behind a setting if it
  is a matter of taste. Timings and sheets (still and mid-orbit, zoomed edges) in the log and sent to the user.

### G. Final (Sonnet)
- One exe from HEAD (`cargo build --release`). Tests: composer_gpu, composer, sdf_node, toolbar.
- Benches at 0.9 and 1.8 and `orbit_error`; a table before/after in "State at the end"; a final sheet of pictures
  (baseline vs now: still, chrome matcap, mid-orbit, meshed layers, reference).
- App screenshots with `tools/screenshot.ps1` (G2_Exp01, no clicks): a still frame; and the menu if it can be opened
  with launch flags. Back up `app.ron` first.
- A short "how the Composer view draws a frame" section at the top of `composer_gpu.rs` (passes, targets, who writes
  what), replacing stale comments.

## Manager rules (survive compaction; follow them all run)
- The manager runs agents, checks each report against this plan and the pictures (look at them), sends unfinished work
  back (SendMessage), starts the next phase. **Never ask the user anything, never stop early, never set a timer that waits
  for a clock time** (usage pauses excepted). The run ends when every phase is done or recorded as failed after two honest
  attempts. No wrap-up until the run is done.
- The user monitors remotely: send comparison sheets and before/after pictures into the session
  (SendUserFile) as they come in, with a one-line caption and the timings.
- Judge pictures by eye (look at them), not by pixel counts against today's. A phase that makes frames slower than the
  baseline is not done: the agent measures where the time went and fixes it or
  reports why it cannot. A phase that fails twice is reverted to its last good commit and recorded; later phases build
  on what passed.
- Usage: check `get_usage` about every 30 minutes while agents run. At about 85% of the 5-hour window, tell the agent to
  commit what passed and pause, then sleep (background) until `resetsAt` and resume it. Same at the weekly limit.
- Every background run: an estimate and a timed check at most 2x it. Kill **by PID** only processes you started; never
  kill geode.exe by name.
- One build folder (`E:\_Noiser\target`), no `CARGO_TARGET_DIR`, no worktrees, no copies of the repo built into target.
  Each agent commits only its own files (`git add <paths>`); never `.claude/worktrees/`.
- Phase G runs when phase 5 is done or when the user is back, whichever comes first.
- Tests: only the area's (`composer_gpu`, `composer`, `sdf_node`, `toolbar`), never the full suite; run each filter
  separately.
- Commits on `night-1214`, messages end `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **No push, no merge, no
  release.** Never commit `E:\_NoiserML\opentopo.key`. The SDF library (`H:/My Drive/GeodeLibrary`) is read-only: copy
  files into `target/scratch/`. Tile Garden is off limits.
- Shell: no PowerShell 5.1 `Set-Content`/`Out-File` for source files (they mangle UTF-8).
- `%APPDATA%\Geode\data\app.ron`: back it up right before each app or headless launch and restore it right after that
  run ends; skip the launch if geode is running.

## Log
- 01:47 Run started on night-1214 (b3af359; 5-hour 56%, resets 03:30 local; weekly 55%). Phase 0 (Sonnet) started.
- 01:49 Phase 0 baseline (G2_Exp01, 1000x1000, release): all layers 13.45 ms/frame at 0.9 and 5.75 at 1.8; orbiting (quarter frames) 6.32 at 0.9 and 3.41 at 1.8; meshed layers (all marched 12.94 / 5.92): Wheels as a mesh 5.07 / 2.83, Body as a mesh 3.16 / 1.35 (0.9 / 1.8); orbit_error per 300000 px, off by >8 / >24: lit 3775 / 1441, chrome (matcap 5) 5464 / 2074. Pictures and sheet.png in target/scratch/baseline; added ignored test baseline_pictures (chrome still, Mug + reference ball).
- 02:22 Phase 1 (G-buffer): baseline re-measured today 12.94 / 6.19 (0.9, whole / orbit). Three splits measured (whole frame at 0.9; in brackets the march pass alone, coarse pass included): a. march + gradient + colour, then occlusion/shadow/lighting: 13.10 (11.82); b. march only, then everything: 14.02 (10.59); c. march + gradient, then colour + occlusion/shadow/lighting: 12.57 (10.98). Kept c: the gradient's four taps cost the march pass 0.4 ms but the lighting pass 1.8; the colour's interpreter costs the march pass more than the lighting pass. Colour after occlusion in the lighting pass: 5% slower (kept first). Not clearing the G-buffer: no gain (bandwidth is not the cost; G-buffer is Rgba32Float distance+gradient, R8 mesh flag).
- 02:22 Quarter frames: as the old one-pass shader (march + shade) on the refactored code 6.85, fused into one pass with the new functions 15.56 (register cliff); as march into the G-buffer's top-left quarter + quarter lighting pass 6.42. Kept the two passes; resolve unchanged. Orbit breakdown (0.9): coarse pass 1.73, quarter march 3.6, quarter lighting 0.63, resolve 0.4. Coarse tile 4 px: 12.94 / 6.75 (coarse 2.56), 16 px: 12.92 / 6.52 (coarse 1.45): 8 stays.
- 02:22 Split committed: 12.43 / 6.38 at 0.9, 5.57 / 3.43 at 1.8; pictures equal to the baseline (max difference 1 of 255). Orbit still ~0.1 over 6.32: see the coarse step cap next.
- 02:28 Coarse pass step cap (it stops early at a safe start; its 15.6k rays are latency-bound on a mostly idle GPU). Whole / orbit at 0.9, 1.8; synthetic 144 spheres (sparse) at 1.8, 0.9: none 12.40/6.40, 5.56/3.42, synth 14.97/8.74, 20.81/10.74; 64: 12.16/6.11, 5.55/3.41, 14.90/8.64, 20.73/10.67; 32: 11.62/5.59, 5.25/3.14, 14.94/8.72, 20.70/10.55; 16: 11.54/5.27, 4.93/2.79, 14.38/7.97, 20.11/9.72. Pixels off by >24 vs baseline (G2 0.9 / 0.9 orbit): 64 0/0, 32 2/2, 16 10/29 (silhouette pixels flipping, grazing rays out of steps). Kept 32.
- 02:30 Phase 1 done (1ab79ca split, b171161 cap). Final, 0.9 / 1.8: whole 11.60 / 5.25 (baseline 13.45 / 5.75), orbit 5.68 / 3.13 (6.32 / 3.41); meshed: all marched 11.62 / 5.21, Wheels as a mesh 4.48 / 2.67 (5.07 / 2.83), Body 2.87 / 1.23 (3.16 / 1.35); orbit_error lit 3776 / 1441, chrome 5464 / 2075 (unchanged). Sheet target/scratch/p1/sheet.png: same pictures (0-2 px per picture differ by >24); patch view checked by eye (p1/patch_view.png); selection highlight not drawn by any test (code path unchanged, moved into the lighting pass).
- 02:46 Phase 2 (raster passes into the G-buffer). Design: layer meshes and an opaque reference (opacity > 0.999) rasterise in one pass into one set of full-size raster targets (Rgba8 colour, alpha 1 layer / 0.5 reference; Rgba16F normal; R32F distance; one Depth32 buffer); `composer_layers.wgsl` folded into `composer_reference.wgsl` (vs, vs_layer, fs_gbuffer). The march (whole or quarter) ends at the raster distance and sets the G-buffer mesh flag; the lighting pass reads a mesh pixel's normal and colour from the raster targets at its picture pixel and lights it with `lit_surface` like the shapes (field occlusion and shadows; the reference keeps its own colour and shows it through matcaps). Deviation from the plan's wording: the raster passes do not write the G-buffer itself, because a quarter frame marches into the G-buffer's top-left quarter while the meshes are drawn at full size every frame; the raster targets are the meshes' G-buffer, read at the full-size pixel (phase 4 can merge them). No new G-buffer target, so albedo costs nothing extra (the Rgba8 colour target existed for layers). A see-through reference is drawn after the lighting: depth pass, then colour blended (LessEqual) where nearer than the picture's distance (no double blending where the ball overlaps itself). Removed: the reference colour/distance/depth targets, bindings 4/5, `composite`, `load_reference`, settings.y/z.
- 02:46 Phase 2 timings (same session phase 1 re-measured first: 11.59/5.66, 5.18/3.15; meshed 11.59/4.47/2.89, 5.28/2.66/1.23). Now, 0.9 / 1.8: whole 11.18 / 5.07, orbit 5.49 / 3.07; all marched 11.22 / 5.09, Wheels as a mesh 4.36 / 2.58, Body 2.79 / 1.20 (the march shader no longer reads the layer normal or the reference). Tests composer_gpu 9, composer 77, sdf_node 14 pass. Sheet target/scratch/p2/sheet.png (phase 1 | phase 2; night_pictures test added in c7c84e1): meshed layers, shadows, selection identical (0-60 px); the opaque reference now lit by the scene's lighting (lighter, with field occlusion; jumps in look against a see-through one, which keeps the simple forward shading); 50% reference matches phase 1. Meshes still cast no field shadows or occlusion (phase 3 SSAO). Quarter frames still off with a reference (history key holds the reference's camera): left to phase 4.
- 02:47 5-hour window 82%: phase 2 told to pause; resume after 03:30 local.
- 02:48 Phase 2: fixed picture reuse ignoring the reference opacity (the key lost it with settings.y; test a_reference_opacity_change_draws_again). Tests composer_gpu 10, composer 78 pass. Paused for the usage limit here: phase 2 is complete (all its commits in); next is phase 3 (SSAO, curvature).
- 03:32 Manager: phase 2 checked (0de496d, f22cb17; sheet p2). 5-hour window reset (weekly 58%). Phase 3 (SSAO, curvature) started.
- 03:57 Phase 3 (SSAO, curvature). Design: new composer_post.wgsl, three passes over the *finished* picture (after the lighting or the resolve, before a see-through reference), reading its distance target (t + octahedral normal, every surface: marched, layer meshes, opaque reference, reprojected orbit pixels): fs_occlusion at half size (16 samples on a screen disc of radius 0.05 x scene diagonal, 3..48 px; per sample max(cos - 0.1, 0) x (1 - d²/R²) range falloff, so no halos behind silhouettes; fixed 4x4 Bayer disc turn), fs_blur (4x4 depth-aware box at half size = every turn once: no noise, no flicker since the pattern is fixed on screen), fs_composite (depth-aware bilinear upsample x the mobile curvature: normal differences k = height/280 px either side, not across 3% depth steps, faded by smoothstep(0.1, 0.5) facing; factor 1 + clamp(bend x 0.9a, -0.5a, 0.6a)) blended 2 x src x dst (mobile's blend) into the picture. Field occlusion removed from lit_surface/light() (surface.a now ±1, the tint flag). Uniform slots: box_hi.w occlusion switch (as before), meshes.y curvature amount (in the picture key, so switching redraws). Quality menu: "Ambient occlusion" switches SSAO; new "Curvature" checkbox + amount slider (Composer only, default on at 0.25, not persisted, like the occlusion switch, so no saved-settings change). Occlusion pass skipped when off; composite skipped when both off.
- 03:57 Phase 3 timings, G2_Exp01 1000x1000, whole / orbit, 0.9 then 1.8. Before (phase 2 code re-measured this session): field occlusion 11.13 / 5.54, 5.08 / 3.10; occlusion off 10.09 / 4.99, 4.53 / 2.84; shadows on (+field AO) 15.70 / 7.14, 7.07 / 4.00. After: SSAO 10.41 / 5.08, 4.69 / 2.92; occlusion off 10.37 / 5.08, 4.67 / 2.84; SSAO + curvature 0.25 10.40 / 5.12, 4.68 / 2.89; shadows on (+SSAO) 15.47 / 7.00, 6.93 / 3.95. SSAO costs 0.0-0.3 ms against the field occlusion's ~1.0 (0.9) / 0.55 (1.8); curvature ~0. Field shadows cost ~5.1 ms at 0.9 and ~2.2 at 1.8 (kept on their switch, default off; meshed layers still cast none, but now receive SSAO and give contact occlusion to marched shapes). Meshed (all marched / Wheels / Body): 10.45 / 3.87 / 2.52 at 0.9, 4.67 / 2.39 / 1.08 at 1.8 (phase 2: 11.21 / 4.37 / 2.79, 5.10 / 2.60 / 1.20). orbit_error per 300k px (>8 / >24): lit SSAO 3844 / 1356, lit no AO 3659 / 1379, lit SSAO + curvature 5999 / 1643; chrome SSAO 5755 / 2115, + curvature 7132 / 2329 (curvature picks up the reprojected pixels' normal error along rims mid-orbit; still frames exact).
- 03:57 Phase 3 pictures: target/scratch/p3/sheet.png (phase 2 field occlusion | SSAO | SSAO + curvature 0.25: G2 lit, G2 chrome, G2 Wheels meshed, Mug + opaque reference), zooms sheet_zoom.png, sheet_zoom_chrome.png. By eye: SSAO a little softer than the field occlusion in tight pockets, clean (a tent-only upsample showed mottling; the half-size box blur removed it), no silhouette halos (contact darkening where the reference ball meets the mug is real proximity); curvature 0.5 looked overdone (white rims), 0.25 reads edges well under lighting and the chrome matcap. Not done: item 4 (see-through reference lit like the opaque one: its forward shader has its own camera light and no matcap; matching needs the Shading uniforms + matcap binding there, or a second deferred pass) - left for phase 4/5. No app screenshot taken. Tests composer_gpu 10, composer 78, sdf_node 14, toolbar 4 pass.
- 03:58 Manager: phase 3 checked (052b105; sheets p3, SSAO clean, curvature 0.25 good). Phase 4 (temporal on the G-buffer) started; 5-hour 16%.
- 04:19 Phase 4 (temporal on the G-buffer), attempt 1. Measured why orbit frames looked combed: with a debug colour per reason, 7007 of 7218 stand-in (furthest-neighbour) pixels per 300k at orbit_error's step 0.02 (2711 at 0.002) came from the age cap (frame-before pixel copied more than 2 times), not from edges: under steady motion a copy chain lands on the newly marched 2x2 phase only on some columns, so whole columns failed, in stripes over flat surfaces. Raising the cap does not help (cap 3: >8/>24 lit+curv 5855/1590, cap 6: 5736/1553, none: 5990/1659; copying normals on from nearest pixels lags the move up to half a pixel per copy: blocky shading). Fresh normal from the field's 4 gradient taps (mean = the on-surface check): lit+curv 4709/1513, chrome+curv 5226/1812 but orbit 6.17 ms at 0.9 (+1.05). Kept: no age cap; a reprojected pixel's normal is the bilinear mix of the four marched pixels around it that are on its surface (distance within the check's tolerance), the frame before's at edges or where the frame before saw the same point (standing still: exact, so 4 still frames still give the whole picture); mesh/reference pixels lit straight from the raster targets (lit_surface), not reprojected. Stand-ins 7218 -> 145 per frame. Whole/orbit 10.39/5.16 (0.9), 4.65/2.91 (1.8), same as phase 3 (10.38/5.12, 4.72/2.87 re-measured). orbit_error >8/>24 (phase 3 -> now): lit 3844/1356 -> 2897/1045, lit+curv 5999/1643 -> 4482/1192, chrome 5755/2115 -> 4375/1670, chrome+curv 7132/2329 -> 5288/1776. By eye (p4/z_nb.png): the combed stripes and blocky shading are gone; a few dark specks at the wheel-hub edges remain.
- 04:27 Phase 4: quarter frames stay on with a reference model (the history key holds its mesh, opacity and model matrix, not its camera); an opaque reference's and layer meshes' pixels in the resolve are lit from the raster targets (exact every frame), a see-through one is drawn over the resolved picture as before. G2 0.9 with a reference ball over half the car (GEODE_REF, new in bench_composer_view and orbit_error): opaque whole 6.17, orbit 3.82 (was a whole frame every orbit frame); 50% whole 10.42, orbit 5.15 (was 10.42). orbit_error >8/>24 with the ball, curvature 0.25: opaque lit 2247/569, chrome 2528/844; 50% lit 3142/880, chrome 3810/1076. an_orbit_fills_in_to_the_whole_picture now also runs with an opaque and a 50% reference (fills in to the exact picture in 4 frames).
- 05:02 Phase 4: rims and creases. Normals mixed from the 2-pixel grid of marched pixels make thin rims dashed. Tried the field's normal (4 gradient taps) in fs_resolve wherever the four marched normals spread (per component > 0.15 / 0.3 / never except edges): 6.27 / 6.32 / 6.24 ms orbit at 0.9 (any extra map() call site in fs_resolve costs ~1 ms through its registers; one call site in a loop of 5 taps: 6.24 too). Frame before's normal there instead: worse (chrome+curv 6950). Kept: fs_resolve marks pixels whose four marched normals turn unevenly (|n00 - n10 - n01 + n11| > 0.3, ~7.5k of 300k px mid-orbit) in the surface target (alpha ±2), and a new pass fs_refine (after a copy of the resolved distances into the G-buffer's distance target) re-lights only those with the field's 4-tap normal; the pass and copy alone cost 0.06 ms. Thresholds: 0.1 + edges 14.2k px 6.14 ms (chrome+curv 3607 >8), 0.1 11.7k px 6.09 (3635), 0.3 7.5k px 5.97 (4197), 3 forward taps reusing fs_resolve's field 5.79 but no gain (one-sided differences are wrong on tight rims). Now whole/orbit 10.37/5.97 at 0.9 (curv 0.25; 6.03 without), 4.65/3.24 at 1.8. orbit_error >8/>24: lit 2398/991, lit+curv 3550/1096, chrome 3444/1323, chrome+curv 4197/1417 (phase 3: 3844/1356, 5999/1643, 5755/2115, 7132/2329).
- 05:24 Phase 4: edges. The on-surface check no longer adds the marched pixels' depth slope to its tolerance (up to 2.5% of the distance, ~12 px, next to inner edges): 1.5 px: lit+curv 3550 -> 3420, chrome+curv 4197 -> 4010 (>8); 0.75 px: worse (3648/4184, more stand-ins). Tried and dropped: a tighter tolerance (0.3 / 0.6 px) next to the background: worse (3742 / 3533 lit+curv), the silhouette comb stays; the nearest instead of the furthest marched pixel as stand-in: worse (4230 / 4963); marching the stand-in pixels (~480 per 300k mid-orbit, ~0.2% of the picture) in a pass of their own after the resolve: orbit 10.9 ms with full lighting, 11.7 with a light-only shader (the full march from the first pass's start with the whole step budget: grazing silhouette rays, too few to fill the GPU. Not tried: a short march from the nearest marched pixel's distance with 16-32 steps, keeping the stand-in when it runs out). Half-res march of edge tiles not tried: same latency-bound grazing rays. Left: the trailing silhouette is ragged by 1-2 px mid-orbit (~430 px per 300k: 280 holes, 150 extra), gone once the view stops.
- 05:25 Phase 4: the see-through reference (opacity < 1) is lit by the view's own `light` (lighting or matcap, its colour showing through a matcap) like the opaque one, so its look no longer jumps at 100%: composer_view.wgsl's vs_forward/fs_forward with the view's bind group (a new forward group whose `previous_distance` is the finished picture's distances) and the reference's uniforms as group 1; composer_reference.wgsl keeps only fs_depth for it (its own forward shading and layout removed). Still forward-blended over the finished picture (no SSAO/curvature on it). Pictures p4/night_before|night_after/mug_reference_half.png.
- 05:26 Phase 4 done (1554ee5, e8c6049, dcd3e60, ea42425, 4278422). Design kept from phase 3 on purpose: the resolve already carries the G-buffer data per pixel (distance, normal, albedo/tint, shadow) and re-lights reprojected pixels with `light` for the current view; SSAO and curvature run on the whole resolved picture. A resolve that writes a G-buffer for a full-size fs_light would re-run `colour()` (interpreter) and shadow taps on every pixel (~2.5 ms). Final, G2 1000x1000, whole / orbit: 0.9 10.40 / 6.01 (curv 0.25: 10.44 / 6.00; phase 3 10.41 / 5.08), 1.8 4.69 / 3.25 (4.69 / 2.92); with an opaque reference ball 6.18 / 4.26 (phase 3: no quarter frames, 6.17 every orbit frame), 50% 10.48 / 6.00 (was 10.42). The +0.9 ms orbit at 0.9 is fs_refine (rim normals). orbit_error >8/>24 per 300k (phase 3 -> now): lit 3844/1356 -> 2307/968, lit+curv 5999/1643 -> 3420/1072, chrome 5755/2115 -> 3282/1284, chrome+curv 7132/2329 -> 4010/1373; with the opaque ball lit+curv 1858/509, 50% 2498/812. Sheet target/scratch/p4/sheet.png (phase 3 mid-orbit | now | whole; lit, chrome, reference, zooms): combed stripes and blocky shading gone, rims continuous; left: trailing silhouettes ragged by 1-2 px mid-orbit, fine creases a little soft until the view stops. Tests composer_gpu 10, composer 78, sdf_node 14 pass (an_orbit_fills_in now also with an opaque and a 50% reference; no limits loosened).
- 05:31 Phase 4 fix: with shadows on, the resolve's mesh/reference pixels traced a shadow ray every orbit frame (lit_surface): orbit with an opaque ball 14.18 ms against 13.57 whole. Now lit with `light` from the raster colour/normal and the frame before's shadow where it saw that surface: 6.40 (no shadows 4.22). Shadows on, no reference: whole/orbit 15.55/7.90 (phase 3 15.52/6.94: fs_refine's +0.9). Budget at 0.9 plainly: orbit 6.00-6.11 across runs (phase 3 5.08-5.16); without fs_refine 5.22 with chrome+curv error 5288/1776, with it ~6.0 and 4010/1373: the +0.8 ms is the 4-tap gradient on ~7.5k scattered rim pixels (SPREAD 0.3; raise it or drop the pass if 6 ms is a hard line). 50% reference under chrome mid-orbit (GEODE_REF=0.5 GEODE_MATCAP=5 curv): 2949/879. Sheet p4/sheet.png now also has see-through rows. Left for later: trailing-silhouette raggedness (1-2 px mid-orbit), the short capped stand-in march above, SSAO/curvature on a see-through reference (forward-blended after them).
- 05:32 Manager: phase 4 checked (sheet p4: stripes gone, rims continuous). fs_refine kept (orbit 6.0 ms, still under the night's 6.3 baseline). Phase 5 (TAA, upsampling) started; 5-hour 47%, weekly 65%.
- 05:45 Phase 5, still-frame antialiasing (2764ca0, da40521). Once a still picture is exact (a whole frame, or the 4th quarter frame after a move), the view draws up to 7 more whole frames with every ray moved within its pixel (Halton 2,3 jitter in `view_ray`, both shaders, and in the raster projection via ReferenceUniforms.light.xy, which nothing read any more) and blends each into the shown colour at 1/n (blit pipeline with a constant blend, no new targets); the picture's distances and surfaces stay the exact frame's, so the next move's quarter frames reproject from them (the frame before's colour is never read). `render` returns true until the 8th; then the picture is kept as before. Thumbnails (capturing) take the picture as it is and start no averaging. New measure `antialias_error` (G2, 600x500, against the same view at 4x4 rays per pixel averaged): AO off, curvature 0, lighting: frame 0 1119 px off by >8 / 251 by >24, after 8 frames 275 / 0 (mean 0.093 -> 0.046). With SSAO/curvature the 4x reference is not comparable (their radii are in pixels), judged by eye: p5/aa_m0_zoom.png, aa_m5_zoom.png (plain | averaged | 4x): stair steps gone, curvature lines a little softer. Cost: no change to whole/orbit (10.36 / 6.00 at 0.9, 4.65 / 3.24 at 1.8, curv 0.25); after each stop 7 extra whole frames (~73 ms of GPU at 0.9, ~108 with shadows), so a quality-menu switch "Smooth edges" (Composer only, on, not persisted like Curvature; Uniforms settings.z).
- 05:58 Phase 5, upsampling (6cfef1f). Where it pays: frames whose scene changes every frame (slider or gizmo drags), which had no history and were whole frames, or with "Halve the 3D views' resolution while dragging" (default on) half-size frames (all targets reallocated at each drag start/stop). Now `ComposerGpu::fast` (set by composer.rs from `drag_scale`, the same pref): the quarter march + quarter lighting, then fs_upsample at full size (no frame before): each unmarched pixel tries the 1/t mix of its four marched neighbours (1.5 px on-surface check), then the nearest neighbour's distance (0.5 px check: 1.5 grew silhouettes in a comb along the marched rows), one `map` call site in a 2-guess loop; normal mixed from the neighbours on that surface, albedo/shadow from the closest, lit with `light` for its own ray (no `colour()` at full size); else the furthest neighbour stands in; rims and edge pixels go to fs_refine as in quarter frames. The drag's last picture then fills in by quarter frames (exact in 4) and is smoothed (8 frames). G2 1000x1000, curv 0.25 (0.9 / 1.8): whole 10.36 / 4.69; upsampled 5.80 / 3.36; render scale at equal cost: 750x750 whole 7.34 / 3.38, 500x500 (today's drag) 4.86 / 2.97. By eye (p5/up2_zoom_09.png, up2_zoom_18.png: whole | upsampled | 750 stretched): upsampled keeps full-resolution shading, creases and curvature lines; its silhouettes step by 2 px; 750 is soft everywhere; 500 blurrier still. Kept as the drag path (sharper than 750 at less cost; +1.0 / +0.4 ms against 500, without reallocating targets). Tried: a short march (24 steps from 3% before the nearest neighbour) for edge pixels: 8.43 / 4.94 ms (+2.6 / +1.6), dropped. Test a_dragged_scene_fills_in_from_a_quarter_frame (lit, chrome, opaque reference: 380-945 of 77k px off by >24 upsampled, exact after 4 quarter frames). Orbit unchanged (6.08-6.11 across runs, same as before the change).
- 06:10 Phase 5, TAA while orbiting (ca6a5b3). fs_taa (composer_post.wgsl), its own pass after SSAO/curvature on quarter frames whose camera moved: this frame's finished colour (copied to a scratch texture: the pass writes the picture), the frame before's shown colour at the point this pixel's distance gives (background: at the far distance, i.e. its direction) in the frame before's camera, clamped to the min/max of the 3x3 around this pixel now, mixed 0.75 history / 0.25 new. Not over a see-through reference (its colour is not in the distances), not on the frames that fill in a still view (so it is exact after 4, then the averaging smooths it). No jitter in quarter frames: the orbit's own motion moves the samples. History fetch: bilinear blurred fine creases a little more each frame; Catmull-Rom from 5 bilinear taps keeps them (kept). Under the same "Smooth edges" switch (one setting: averaging when still, TAA while moving). Orbit cost (G2 1000x1000, curv 0.25): 6.08 -> 6.13 ms at 0.9, 3.26 -> 3.32 at 1.8 (whole unchanged 10.36 / 4.62). Numbers per 300k px (>8 / >24 / mean), step 0.02: against the 4x4 supersampled view (AO off): lit off 2771/1007/0.253, bilinear TAA 3100/1087/0.318, Catmull-Rom 2898/1103/0.292; chrome off 4307/1273/0.294, on 5183/881/0.405; step 0.002 lit off 2175/662, bilinear 2227/794, Catmull-Rom 2158/836. orbit_error against 1-sample whole frames (curv 0.25) rises as expected from smoother edges: lit 3420/1072 -> 4276/1436, chrome 4010/1373 -> 6778/1456. Mixed numbers; by eye (p5/taa_zoom_fast2.png, taa_zoom_chrome*.png) the ragged, speckled silhouettes of mid-orbit frames are gone, no ghosting seen at 0.02 rad/frame, interior a touch softer than a whole frame. Kept on. Left: when the orbit stops, the 3 fill-in quarter frames are shown without TAA (a brief return of stair steps before the averaging smooths them, ~3 + 7 frames); jittered quarter frames (true AA in motion) not tried.
- 06:10 Phase 5 together: all on by default (Smooth edges on; drags upsampled when "Halve the 3D views' resolution while dragging" is on, its default). Orbit 6.13 / 3.32 ms, whole 10.37 / 4.63, drag frames 5.80 / 3.36 (were half-size 4.86 / 2.97, blurry). Sheet target/scratch/p5/sheet.png (4x zooms): still (phase 4 | averaged | 4x4), mid-orbit lit (phase 4 | bilinear TAA | Catmull-Rom TAA | 4x4), mid-orbit chrome (phase 4 | TAA | whole), drag 0.9 and 1.8 (whole | upsampled | 750 px | 500 px). Thumbnails: capturing takes no quarter/upsampled frame and starts no averaging (unchanged path: a whole frame). Tests: composer_gpu 11, composer 79, sdf_node 14, toolbar 4 pass (new: a_dragged_scene_fills_in_from_a_quarter_frame; an_orbit_fills_in now also checks the averaging ends and keeps the picture).
- 06:16 Phase 5 fixes (40f04d6). (1) Upsampled drag frames were slower than the half-size drag they replace (5.80 / 3.36 against 4.86 / 2.97): the copy + fs_refine after fs_upsample was most of it; skipped on upsampled frames (rims a little softer, p5/up3_zoom_09.png, up3_zoom_18.png; the quarter frames after the drag make them exact). Now 5.19 / 3.08 against 4.86 / 2.99 (+0.3 / +0.1 ms; not measured: the half-size path reallocated every target at each drag start and stop and drew a whole frame at release). Kept as the drag path for its sharpness; if +0.3 ms at 0.9 is too much, the old path is `scale * 0.5` in composer.rs's `drag_scale` call with `fast: false`. (2) Stopping an orbit turned edges ragged and speckled for 2 frames (the fill-in quarter frames had no TAA) before the exact frame and the averaging (p5/stop_sheet.png). TAA now runs on every quarter frame with Smooth edges on (still camera: the frame before in place, no ghosts; distances and surfaces stay exact): p5/stop_sheet2.png shows no speckled frames. an_orbit_fills_in checks exactness after 4 with smoothing off and, with it on, the smoothed first frame, the averaging's end and the kept picture. Final (G2 1000x1000, curv 0.25, 0.9 / 1.8): whole 10.39 / 4.68, orbit 6.19 / 3.34 (6.08-6.23 across runs at 0.9; phase 4 6.00-6.11), drag 5.19 / 3.08. Tests on HEAD: composer_gpu 11, composer 79, sdf_node 14, toolbar 4 pass. Sheet target/scratch/p5/sheet.png regenerated with these drag numbers. The app was not run: composer.rs's `fast` from `drag_scale` and the menu switch are covered by tests only.
- 06:17 Manager: phase 5 checked (sheet p5: TAA clears orbit speckle, still frames averaged, drags upsampled). Phase G (Sonnet) started.

## State at the end
Branch `night-1214`, from `main` at 83ccf0c. Nothing pushed, merged or released. Phase G ran on HEAD (exe `target/release/geode.exe`).

### What landed
- **0 Baseline** (ff6b0a4): timings and pictures in `target/scratch/baseline`.
- **1 G-buffer** (1ab79ca, b171161): the march writes distance + gradient + mesh flag; a separate lighting pass colours, shadows and lights. Split c (march + gradient, then colour + shadow + lighting) was the fastest of three; first pass capped at 32 steps.
- **2 Raster passes** (0de496d, f22cb17): layer meshes and an opaque reference rasterise together into raster targets (colour, normal, distance, depth); the march ends at their distance; the lighting pass lights them like shapes. `composer_layers.wgsl` folded into `composer_reference.wgsl`. Deviation: raster targets are the meshes' G-buffer (not merged into the march's), because quarter frames march a quarter-size G-buffer.
- **3 SSAO + curvature** (052b105, 89b4d70): `composer_post.wgsl`, screen-space occlusion (half size, depth-aware blur) for shapes, meshes and the reference; replaces the field occlusion; screen-space curvature ported from the mobile app.
- **4 Temporal on the G-buffer** (1554ee5, e8c6049, dcd3e60, ea42425, 4278422, 91236e9): orbit frames reproject at any age with normals from marched neighbours (combed stripes gone), quarter frames stay on with a reference model, `fs_refine` re-lights rims with the field's normal, see-through reference lit like the opaque one.
- **5 Jitter/TAA, upsampling** (2764ca0, da40521, 6cfef1f, ca6a5b3, 40f04d6): a still picture averages 8 jittered frames; TAA on quarter frames (Catmull-Rom history, 3x3 clamp); drag frames march a quarter and `fs_upsample` instead of halving the resolution.
- Log commits: b3af359 (plan), 640c4f2, c3b2886, 5f48a9b, 702ea08, d9d702e, 2cba9fb, 28f5af7, ba3c374; tests/benches: c7c84e1 (night_pictures).

### Before / after (G2_Exp01 copy, 1000x1000, release, ms per frame, median of 9)
| | baseline 0.9 | now 0.9 | baseline 1.8 | now 1.8 |
|---|---|---|---|---|
| whole frame | 13.45 | 10.41 | 5.75 | 4.68 |
| orbit (quarter frames) | 6.32 | 6.15 | 3.41 | 3.33 |
| all layers marched (meshed bench) | 12.94 | 10.42 | 5.92 | 4.68 |
| Wheels as a mesh | 5.07 | 3.85 | 2.83 | 2.39 |
| Body as a mesh | 3.16 | 2.55 | 1.35 | 1.09 |

`orbit_error` per 300000 px, off by >8 / >24 (now includes SSAO, curvature 0.25, TAA, so it is not like for like; edges are smoother but differ from the 1-sample picture):
| | baseline | now |
|---|---|---|
| lit (matcap 0) | 3775 / 1441 | 3356 / 1332 |
| chrome (matcap 5) | 5464 / 2074 | 5970 / 1302 |

Also (phase logs): drag frames 5.19 / 3.08 ms (old half-size drag 4.86 / 2.99, blurry); an opaque reference ball no longer forces whole frames while orbiting (6.2 / 4.3 ms vs a whole frame each time); shadows cost ~5 ms at 0.9.

### New settings and defaults
- "Ambient occlusion" in the quality menu now switches SSAO (default on as before).
- "Curvature" checkbox + amount slider, default on, 0.25 (`CURVATURE`).
- "Smooth edges" (averaging when still, TAA while moving), default on.
- Drag upsampling follows the existing "Halve the 3D views' resolution while dragging" pref (default on): `ComposerGpu::fast`. The old half-size path is `scale * 0.5` in composer.rs's `drag_scale` call with `fast: false`.
- The new switches (curvature, amount, smooth edges) are not saved between sessions, like the occlusion switch; no saved-settings change.

### What was checked and how
- Tests (each filter run separately, HEAD): composer_gpu 11 passed, composer 79, sdf_node 14, toolbar 4; none failed.
- Benches above on HEAD (`bench_composer_view` quick, `bench_meshed_layers` at 0.9 and 1.8, `orbit_error`); logs and pictures in `target/scratch/g`.
- Pictures: `target/scratch/g/sheet.png` (baseline | now: still lit, chrome, mid-orbit lit, Wheels meshed, Mug + reference, 4x zooms of edges). Per phase sheets in `target/scratch/p1..p5`.
- App screenshot, no clicks: `target/scratch/g/app.png` (G2_Exp01 opened in the Composer, still view; `app.ron` restored and verified by hash). The quality menu cannot be opened by launch flags, so the menu and its three switches were not checked in the app. The drag path (`fast` from `drag_scale`) is covered by tests only.
- Nothing was ever clicked or dragged in the app.

### What is left
- A see-through reference gets no SSAO, curvature or TAA (drawn forward after them).
- Meshed layers cast no shadows (field shadows hold only the marched layers); they receive SSAO.
- Drag frames have 2 px silhouette steps (fs_upsample), rims a little soft until the quarter frames after the drag fill in.
- Ragged trailing silhouettes (1-2 px) in raw orbit frames; hidden by TAA, gone when the view stops. A short capped march for stand-in pixels was not tried.
- Field shadows cost ~5 ms at 0.9 (default off).
- fs_refine costs ~0.8 ms of the 6 ms orbit at 0.9 (raise its spread threshold or drop it if 6 ms is a hard line).
- The new switches are not saved.
- Library thumbnails take a whole frame without averaging (so no smoothed edges in thumbnails).
