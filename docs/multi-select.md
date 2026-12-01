# Selecting and editing several nodes (work in progress)

The request: select several objects in the SDF Composer (and several nodes in the Noise, Mesh and Landscape graphs) and
edit them together. The gizmo stays on the first selected object; moving, rotating and scaling carry the others along,
keeping the selection's shape (scaling also moves their positions about the gizmo). The details panel shows the
settings all selected objects have; editing one sets it on all of them. A setting whose values differ between them is
shown in yellow, and editing it makes them equal again (normal colour).

## Done (SDF Composer, `src/composer.rs`)

- Selection: `selection` is the first selected node (it holds the gizmo), `also` the further ones in the order they
  were added. `select_only` replaces the selection (every structural edit uses it, so stale paths cannot linger),
  `toggle_selected` adds or removes one, `selected_paths` lists them.
- Ctrl-click or Shift-click in the outliner, and Ctrl-click in the viewport (Shift-drag pans there), add to or take out
  of the selection. Selected rows are highlighted; the viewport highlights every selected node
  (`sdf_model::file_scene_marked`).
- Dragging the gizmo moves, rotates and scales the other selected nodes along (`Composer::followers`, `follow`):
  each keeps its offset from the gizmo, turned by the same rotation and stretched by the same scale factors along the
  gizmo's axes; their own rotation and scale change by the same amounts. A node inside another selected node is left
  out (it moves with its parent).
- Control points: every selected point shows a white dot; dragging any of them moves all selected points (and other
  selected nodes); the first point's ring scales the size of every selected point. Points of every spline with a
  selected point are shown.
- Delete removes every selected node (a spline keeps at least two points).
- The widget helpers know about shared editing (`SharedEdit` in a thread-local): `shows(key)` hides settings not all
  selected nodes have, `mark(is_mixed(key))` draws a row label in yellow, `vec3_keyed` draws differing components in
  yellow, and `touched(key)` records what the user changed. `param_number`, `param_flag`, `param_choice` and
  `transform_rows` already use them. `shared_settings`, `setting_value` and `copy_setting` compute the common and
  differing settings and copy one setting between nodes.

## Still to do (SDF Composer)

1. Wire the inspector (`Composer::inspector`) to it:
   - With 2+ nodes selected: if points are mixed with other nodes, show only a message; otherwise compute
     `shared_settings` over the selected nodes and set `SHARED` (`active: true`) before drawing.
   - Decide the sections by "all selected are shapes / splines / groups / points" instead of the first node's kind.
     Heading "3 shapes", "2 splines", "4 points" or "5 nodes".
   - Name, Form (brush), Color and Operation set fields directly: call `mark(is_mixed(key))` before their row and
     `touched(key)` when they change ("name", "brush", "color", "mode"). Count and Steps (repetition) use
     "linear_repeats" and "steps". A point's Size touches "scale.0" to "scale.2".
   - Symmetry shows when the first node has `mirror_x` and `shows("mirror_x")`; Color for shapes and splines, or when
     `shows("color")` with several selected.
   - After drawing: take `touched` from `SHARED`, reset it to `SharedEdit::default()`, and `copy_setting` each touched
     key from the first node to every other selected node. A Flip click is applied to every selected node with
     `flip_node` (not copied).
   - Remove the `#[allow(dead_code)]` lines on the helpers.
2. Tests: Ctrl-click selection in the outliner and the viewport; a move and a scale drag with two shapes (positions
   keep their shape, second shape scaled); the inspector shows yellow for differing Blend and copies an edit to both;
   mixed kinds hide kind-specific settings; deleting several nodes.
3. Duplicate, Up/Down and Wrap in group act on the first node only and clear the rest of the selection; extending them
   to the whole selection is optional.

## Graphs (Noise, Mesh, Landscape)

Being done on the branch `graph-multi-edit` (worktree `C:\Dev\Noiser-graph-multiedit`), not merged and not pushed
when this was written. Plan given to it: nodes of one kind edited together by comparing the first node's serialized
settings before and after the panel draws and copying the changed ones to the others; every `row`/`prow` in
`src/props.rs` (and the other property panels) given its setting's key so a differing setting is drawn in yellow;
mixed kinds only show a count; one undo step per edit. Check its commits and tests before merging.
