# Selecting and editing several nodes

Select several objects in the SDF Composer, or several nodes in the Noise, Mesh and Landscape graphs, and edit them
together. The gizmo stays on the first selected object; moving, rotating and scaling carry the others along, keeping
the selection's shape (scaling also moves their positions about the gizmo). The details panel shows the settings all
selected objects have; editing one sets it on all of them. A setting whose values differ between them is shown in
yellow, and editing it makes them equal again.

## SDF Composer (`src/composer.rs`)

- Selection: `selection` is the first selected node (it holds the gizmo), `also` the further ones in the order they
  were added. `select_only` replaces the selection (every structural edit uses it, so stale paths cannot linger),
  `toggle_selected` adds or removes one, `selected_paths` lists them.
- Ctrl-click or Shift-click in the outliner, and Ctrl-click in the viewport (Shift-drag pans there), add to or take out
  of the selection. Every selected node is highlighted (`sdf_model::file_scene_marked`).
- Dragging the gizmo carries the other selected nodes along (`Composer::followers`, `follow`): each keeps its offset
  from the gizmo, turned by the same rotation and stretched by the same scale factors along the gizmo's axes; their own
  rotation and scale change by the same amounts. A node inside another selected node is left out (it moves with its
  parent).
- Control points: every selected point shows a white dot; dragging any of them moves all of the selection; the first
  point's ring scales the size of every selected point.
- Delete removes every selected node (a spline keeps at least two points). Duplicate, Up/Down and Wrap in group act
  on the first node and clear the rest of the selection.
- The inspector draws the first node's panel inside a `SharedEdit` (thread-local): `shows(key)` hides settings not all
  selected nodes have, `mark(is_mixed(key))` draws a row label in yellow, `vec3_keyed` draws differing components in
  yellow, and `touched(key)` records what was changed; afterwards `copy_setting` copies exactly those settings to the
  other nodes (a Flip is applied to each node instead). Points mixed with other kinds show only a message.

## Graphs

Branch `graph-multi-edit`: nodes of one kind are edited together; each property row knows its setting's key, so a
differing setting is drawn in yellow; mixed kinds show a count. See that branch's commits for the details.
