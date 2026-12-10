# Geode Mobile: unattended night plan (2026-12-09)

Work for one agent, alone, overnight, on branch `android-spike` in `mobile/`. It continues phase 3 (core editing) of
`docs/android-plan.md` and starts phase 4. Each task is checked on desktop, then on the tablet (plugged in all night)
with faked pen and finger input; the user tries it by hand in the morning. There's more here than one night: do them
in order and stop where the night ends.

## Rules for the night

- **Local only.** Commit after each task, never push, never merge, stay on `android-spike`.
- **Check every task before committing**, as the task says: a unit test, a scripted desktop run
  (`GEODE_MOBILE_DEMO`, `GEODE_MOBILE_SHOT` for a screenshot), and reading the screenshot. A task that cannot be checked
  is not done: write down why and move on.
- **Tests:** only the mobile crate's (`cargo test --release --manifest-path mobile/Cargo.toml --lib`). Never the
  desktop's whole suite. Desktop `geode.exe` only for `--validate` / `--describe` / `--preview` of saved files.
- **Don't change shared desktop files** (`src/sdf_file.rs`, `src/sdf_model.rs`, `src/icons.rs`, the WGSL library) except
  to add an icon SVG to `assets/ui_icons/` plus its line in `icons.rs`. Don't touch `examples/`. Scratch files in the
  session scratchpad; test files in `GEODE_MOBILE_FILES` there, not the user's library.
- **Shell:** one plain command per call in the worktree (combined commands get refused there); don't kill `geode.exe`
  by name.
- **Tablet (stays plugged in, `R52TA0GLT6L`):** after each task's desktop check, build the APK
  (`& ./mobile/build-apk.ps1`), install it, and drive the new feature with faked input, then screenshot and read it:
  - pen: `adb -s R52TA0GLT6L shell input stylus tap X Y` / `input stylus swipe X1 Y1 X2 Y2 MS` (the app sees a pen:
    checked, a stylus swipe on the body dragged it);
  - finger: `input touchscreen tap` / `swipe` (one finger only: pinch and two/three-finger taps can't be faked, their
    unit tests stand in);
  - screenshot: `shell screencap -p /sdcard/geode_shot.png`, then `pull` (never `exec-out` redirected: it corrupts the
    PNG); coordinates are screenshot pixels (2560x1600); find widgets in the last screenshot before tapping;
  - errors: `logcat -d -s geode:E`.
  Only the Geode app: no device settings, no other apps. Test saves go under new names (`NightTest*.sdf`) and are
  deleted after; the user's `ToyRobot.sdf` in the app folder is left alone. If the tablet drops off `adb devices`, carry
  on with desktop checks and say so in the report.
- **Taste calls:** take the plan's layout (`## Layout`) and the desktop app's look; note any real choice in the morning
  report instead of asking.
- **Stuck for more than about an hour on one task:** write down where it stands, commit what works behind no flag, and
  go to the next task.

## Tasks, in order

Each ends in one commit. Later ones build on earlier ones; skip only what is blocked.

### 1. One edit path for any change

Today only moves remesh partially (`apply_move`). Make it `apply_edit(node, change)`: take the model before, apply the
change through `Doc`, and remesh the chunks the node reaches before or after (the same reach rule, half resolution while
a drag or slider is held, full on release). Moves use it; tasks 2 to 4 use it too.
**Check:** the existing scripted move still gives the same triangle count as a full remesh on the same lattice
(55,788 for ToyRobot's body); a unit test that changing a shape's size by hand and remeshing partially equals a full
remesh.

### 2. Shape tree (left drawer)

Layers, then groups and shapes, as in the desktop Composer: icon by brush and mode (`icons::brush_icon`,
`icons::mode_icon`, `icons::mode_color`), name, an eye to hide or show (a hidden node changes the model: full remesh is
fine). Tapping a row selects the node (same selection as the viewport, gizmo included); selecting in the viewport
highlights the row. The drawer opens and closes from a header button and can stay open on the tablet. Rows at least
40 points tall for fingers.
**Check:** unit test that each row's path is the `NodeRef` the viewport picks; screenshot with the drawer open and the
body selected in both.

### 3. Parameter panel (right side) for the selected node

Name; mode (add, sub, intersect, paint, ...); blend; position; rotation in degrees (the file stores radians); size or
scale; round, and the brush's own parameters where the desktop Composer shows them; mirror x/y/z. Numbers are
relative-drag sliders with tap-to-type. Each change goes through `apply_edit` with one undo step per gesture (checkpoint
on press, not every frame).
**Check:** screenshot with the panel; scripted change of blend and size, then save, then desktop
`geode --validate` and `--describe` of the saved file show the new values and nothing else changed.

### 4. Context actions

With a node selected: duplicate (offset a little, selected), delete, and the mode switch. With nothing selected: add a
shape (sphere, cube, cylinder) at the middle of the view, selected, so the gizmo can place it. Undoable.
**Check:** scripted add, duplicate, delete; save; desktop `--validate` passes and `--preview` shows the result.

### 5. Gizmo rotate and scale

A toggle beside undo/redo: move (today), rotate (three rings, drag around an axis; the rotation goes through the layer
and group frames like `move_node`), scale (the axis tips scale along their axis; the centre scales uniformly). Snapping
off for now.
**Check:** unit tests in `edit.rs` like `move_follows_world_delta_through_groups`: a rotation about a world axis and a
uniform scale give the expected surface; screenshot in each mode.

### 6. Losslessness

For each bundled example: open, save without editing, and compare with the original as JSON (no difference); after one
move, only the moved node's position differs. Put this in a unit test.
**Check:** the test passes for all six examples.

The desktop Composer is the reference for tasks 7 to 11 (layers top left, shape toolbar, tree with eye/operation/form
per row and duplicate/delete/up/down beside it, inspector on the right, gizmo with axis arrows and plane squares): same
names, icons, order and operation colours, laid out for touch.

### 7. Shape colours

Mobile draws everything grey; desktop shows each shape's `color` (and paint). Carry a colour per vertex from the node
that owns the surface there (`LayerField::owner`), selection tint on top.
**Check:** ToyRobot and Mushroom screenshots beside desktop `geode --preview` of the same files: the same colours where
the same shapes show.

### 8. Inspector parity

Whatever task 3 left out of the desktop inspector: Form (switch brush), Flip X/Y/Z, Color (a touch colour picker),
Operation as the desktop's grid of nine in their colours, Blend edge (chamfer), Bevel, Repetition (mode, count, steps),
Symmetry X/Y/Z, reset buttons beside position/rotation/scale.
**Check:** each control changed once by script; save; `--describe` shows each change and nothing else; screenshot.

### 9. Tree and layer parity

Layers panel (add, hide, rename, the active layer), shape toolbar (sphere, cube, cylinder, prism, polygon, group; spline
waits for phase 4), reorder up/down, duplicate/delete beside the tree as on desktop, move a node into or out of a group,
move to another layer.
**Check:** unit tests on the `Doc` operations (paths stay valid, undo restores the file exactly); scripted reorder and
group; `--validate` of the saved file.

### 10. Gizmo plane handles and camera

The three plane squares of the desktop gizmo (move in XY, YZ, XZ). Camera: two-finger drag pans (one orbits, pinch
zooms), buttons for frame all, frame selection, front/right/top.
**Check:** a unit test that a plane drag keeps the third coordinate; screenshots after each camera button.

### 11. Per-chunk shape lists

Plan `## Rendering` point 3, "the biggest win" on mobile GPUs: each dirty chunk samples only the ops whose bounds (grown
by blend) touch it, not the whole tree. Read how the desktop's `file_scene_marked_culled` and the sampler's `cull`
margin already cut work before adding anything.
**Check:** same triangles as now on all six examples (full remesh); Bench on the tablet (tap the Bench button, read
`logcat -s geode:I`) before and after, on ToyRobot and Snowman at 384: report both.

### 12. Files

New (empty file with one sphere), Save as (name typed), open the last file on launch, autosave a few seconds after an
edit, and a warning when the file changed on disk since it was opened (a sync app may have replaced it).
**Check:** unit tests for the change check and autosave timing; on the tablet: edit, wait, kill and restart the app
(`am force-stop no.geode.mobile`, then `am start`), the edit is still there.

### 13. Add on the surface

Phase 4's first tool: with an add tool chosen, a pen tap on a surface places the shape there aligned to the surface
normal; dragging before lifting sets its size.
**Check:** scripted stylus tap and swipe on the tablet; screenshot; `--describe` shows the new shape's position on the
surface it was placed on.

### 14. If time is left

No redraw while static, measured (frames drawn over 10 idle seconds = 0); the frame cap preference (30/60/90) from
`## Power`; snapping for the gizmo (grid steps, held from a header toggle until the thumb bar exists).

## Phases (one agent at a time: same crate, same tablet)

| | Tasks | Model |
|---|---|---|
| A | 2 shape tree, 3 parameter panel, 8 inspector parity | Opus |
| B | 4 context actions, 9 tree and layer parity | Sonnet |
| C | 5 gizmo rotate/scale, 10 plane handles and camera | Sonnet |
| D | 7 shape colours, 6 losslessness | Sonnet |
| E | 11 per-chunk shape lists | Sonnet |
| F | 12 files, 13 add on surface | Sonnet |
| G | 14 if time is left, then the morning report | Sonnet |

Task 1 was done by the manager (c64d30f). The user (20:32): Opus agents use up the 5-hour window fast; Sonnet for B to G
(A was already running on Opus).

## Manager rules (survive compaction; follow them all run)

- The manager runs one agent per phase, in order. The agent gets this file's path, its phase, the rules above ("Rules for
  the night") and the relevant files; it reports what it did, the commits, how each task was checked, and the full paths
  of its desktop and tablet screenshots.
- The manager checks each report against the tasks' **Check** lines and looks at the screenshots itself; it sends
  unfinished work back to the same agent (SendMessage), then starts the next phase. A phase that fails twice honestly is
  recorded as failed with the reason, and the run goes on.
- **Never ask the user anything, never stop early, never wrap up before the plan is done, never set a timer that waits
  for a clock time** (usage pauses excepted). The run ends when every phase is done or recorded as failed.
- The user monitors remotely: send the meaningful screenshots into the session (SendUserFile) with a one-line caption as
  they come in, and a one-line status note between phases.
- Usage: check `get_usage` about every 30 minutes. At about 85% of the 5-hour window, tell the agent to commit what passes
  and pause, sleep in the background until `resetsAt`, then resume it.
- Every background process: an estimate and a timed check at most 2x it; kill only processes the run started, by PID.
- Log each phase start, result and commit below with the local time.

## Log

- 20:25 Run started (5-hour 21%, resets 00:39 local; weekly 3%). Task 1 done (c64d30f): `apply_edit`; ToyRobot body
  move and a x1.25 size change both give the same triangles as a full remesh (55,788 / 63,596); tablet pen drag 22 ms
  per update, pen lift 41 chunks in 122 ms. Phase A next.
- 20:28 Phase A started (Opus). 20:32 the user: Sonnet for the later phases; send pictures as phases finish.
- 20:50 Phase A done (e014988 tree, 7a00c3c inspector, 228c2f0 parity, 89666b8 soft keyboard); checks passed on desktop
  and tablet, manager looked at the screenshots. Open: the keyboard covers the focused field; stylus tap on a field opens
  Samsung handwriting; picker copy button shows a missing glyph; **launch opens the bundled ToyRobot with the save path
  of the user's own ToyRobot.sdf (Save would overwrite it): fixed first in B.** 5-hour 61% (Opus used 40% in 21 min).
  Phase B started (Sonnet).
- 21:02 Phase B done (1edd9e3 launch no longer overwrites the user's file, c734d1b context actions, 2c3d992 tree and layer
  parity, 9423ba7 re-select fix); 30/30 tests; manager looked at the tablet screenshot. The tablet dropped off adb at
  the end: it has the 2c3d992 build, `mobile/dist` has 9423ba7 (install when it's back). Open: new shapes are large
  (1/6 of view distance); left toolbars take four rows. 5-hour 79%: **paused until the 00:40 reset**, then phase C.
- 00:43 Window reset (0% used, weekly 12%), tablet on adb with the 9423ba7 build. Phase C started (Sonnet).
- 00:59 Phase C done (b52445e rotate/scale, 22c4cf4 planes and camera, 196f5ae rotate follows the pen); 35/35 tests; manager
  looked at the tablet screenshots. Not checked: two-finger pan/pinch by hand. The agent swiped away the (passcode-less)
  lock screen. Open: the Samsung taskbar covers the bottom of the app (no bottom inset); camera column overlaps the
  model when zoomed in; a group far from its children shows its gizmo away from the shape. 5-hour 12%. Phase D started.
- 01:11 Phase D done (ba037bd colours, 831adc3 lossless test for all six examples, 02bb1b8 picked colour remeshes);
  37/37 tests; manager looked at the screenshots. `geode --preview` is grey, so colours were compared with the file
  values. Cost: drag update about +5.5 ms (to 31-36 ms on the tablet). Open: selection orange is close to the ToyRobot
  Panel orange; colour swatch looks lighter than the surface. 5-hour 20%. Phase E started.
- 01:51 Phase E done (5ff1180 Bench timings, a337fb2 per-chunk shape lists); 39/39 tests. Tablet at 384, ToyRobot: drag
  129 -> 117 ms, full mesh ~2000 -> ~1500 ms; Snowman drag unchanged, full mesh -14%. **Adreno: several compute
  dispatches in one pass lose chunks; one pass per dispatch (comment in gpu_sampler.rs), desktop tests do not catch
  it.** Next speed lever: the fixed cost per GPU round trip. Open: Mushroom at 384 may be slow enough for an "app not
  responding" (not measured). 5-hour 31%. Phase F started.
- 02:05 Phase F done (86c0ffa files and autosave, 87e467c Place tool); 46/46 tests; manager looked at the screenshots.
  The user's ToyRobot.sdf on the tablet is byte-identical to the backup (scratchpad/tablet_backup_F). Found: thin dark
  lines on the Snowman after a pen move (likely a partial-remesh miss). 5-hour 41%. Phase G started: that bug, the
  taskbar covering the bottom, then task 14.
- 02:27 Phase G done (64cff23 lost drag, 9ef759a taskbar inset, beb2481 idle, d473268 fps cap, 5c9e4d5 snap, 9e10aa8 test);
  49/49 tests (run by the manager too). Morning report written at the top of docs/android-plan.md. **Run finished.**

## Morning report

Append a dated section to the top of `docs/android-plan.md` ("Current state"): what was done, task by task, with the
commit, what was checked and how, what wasn't, the taste choices made, and the list of things to try on the tablet. Also
list what the user has to decide. Leave the screenshots in the scratchpad and name their full paths in the report.
