# Geode Mobile: unattended night plan (2026-12-09)

Work for one agent, alone, overnight, on branch `android-spike` in `mobile/`. It continues phase 3 (core editing) of
`docs/android-plan.md`. Everything here can be built and checked on desktop; the user tries it on the tablet in the
morning.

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
- **Tablet:** if `adb devices` lists `R52TA0GLT6L` at the end, build the APK, install it and take one screenshot. No
  other device actions. If it isn't listed, skip that.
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

### 7. If time is left

In this order: layers in the tree (add, hide, pick the active layer); no redraw while static, measured (frames drawn
over 10 idle seconds = 0); the frame cap preference (30/60/90) from `## Power`.

## Morning report

Append a dated section to the top of `docs/android-plan.md` ("Current state"): what was done, task by task, with the
commit, what was checked and how, what wasn't, the taste choices made, and the list of things to try on the tablet. Also
list what the user has to decide. Leave the screenshots in the scratchpad and name their full paths in the report.
