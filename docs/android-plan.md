# Geode Mobile: plan

A simplified Geode for Android tablets and phones: the SDF Composer only. Primary use: make SDF shapes on the move, finish
them on desktop later. Personal tool first; iOS is a maybe.

## Current state (2026-12-10): day run done

Every phase of `docs/android-day-plan.md` is built, on branch `android-spike`, local only (nothing pushed or merged).
92 mobile tests pass. The tablet has the final build, also in `mobile/dist/geode_mobile.apk`. The phone was not
connected, so the upright layout has only been seen at phone size on the desktop. Your three files on the tablet are
byte-identical to this morning.

### Connect your Drive library (your steps)

1. Install a sync app (FolderSync or Autosync) and two-way sync Drive `GeodeLibrary` to
   `/storage/emulated/0/GeodeLibrary`.
2. In Geode Mobile: Files > Allow access to all files, switch it on, go back.
3. The browser then shows `GeodeLibrary/SDFs`. "Copy 3 files into the library" moves your existing work over.

Nothing has been tested with that access granted or with a real synced folder.

### What changed

| Phase | What | Commits |
|---|---|---|
| A bugs | inspector swipe scrolls, restart crash, save on leaving, new-shape size, colour picker, far-group gizmo | ccd2705, dfadb13, b06b4f8, 444b9a6, b09beaa, 4d55d8f |
| B files | file browser with thumbnails replaces the top bar; library folder | 130be3c, eb1fd7a, 38028ee, 49327ce |
| C phone | upright layout with a bottom sheet | 9c370bc |
| D reference | your character built in (18k triangles); OBJ/FBX from the library's `Reference` folder | 921e5fa, 25bfea3 |
| E outliner | collapse groups, delete layer, drag rows by a handle, select several | 0feace9, 18b2b25, 1fcf698, 17304c9, f04b3e6, 14cc304 |
| F splines | add, edit, draw with the pen; duplicate now copies in place | 64dfa08, 27e7d20, 966cbfa, cf122ef |
| G tools | long-press menu, hover tint, OBJ/PLY export, World/Local gizmo, colours toggle, group colours | 440a80b, 0940074, 05f7275, 3ec4ae5, 0da402e, 1e20828, 62e889d, 7d53e5e |
| H speed | longest freeze at 384 went from 3 s to 0.2 s; drags slightly faster | f7d06b5, 8ad8aa5, 2f4192b |
| I battery | frame cap per power state, heat caps at 30; a still screen draws nothing | d2d81f8 |
| tablet check | G, E, F features tried on the tablet and work; two status-line texts fixed | c1eecc9, e7a7153 |

### Not checked

- The phone: nothing from today.
- Pen hover tint, two-finger gestures, sideways drag and tap-to-type on number fields.
- Anything with a real synced library, including your own `Reference` folder.
- Battery: unplugged, battery saver off, thermal back-off.

### Try these

1. Hover the pen over shapes (tint), then hold still on one for the menu.
2. Two fingers: pan, pinch, two-finger tap to undo.
3. Draw a spline with the pen (Place bar), then drag its points.
4. Files, the reference human (tap an empty spot, then Reference on the right), group colours.
5. The phone, once plugged in: `adb -s R5CXC3EPPFV install -r mobile/dist/geode_mobile.apk`

### Decisions for you

- Battery saver beats the charger, so your plugged-in tablet (saver on) runs at 30 fps. Keep that?
- Should a drawn spline follow the surface? Now it stays in the view plane and sinks into curved shapes.
- Dropping a row on a shape groups the two, as on desktop. Keep it on touch?

### Choices made without you

- Group colours: blue, teal, green, sand, mauve, rose.
- Frame caps 90 (charger), 60 (battery), 30 (saver). Reference hidden by default, height 5, opacity 0.6.
- Phone: selecting a shape doesn't open the bottom sheet; camera controls are one button.
- Dragging rows works only by the handle, so swiping the list scrolls it.

### Screenshots

In `C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad\` (a reboot or cleanup can remove them):
`b_browser.png`, `phone_props.png`, `refshot\tablet_human.png`, `e_t7.png`, `spl.png`, `groups.png`, `g2_menu.png`,
`i_settings.png`, `spline_sinks.png`.

The tablet check cleared the tablet's crash log before it started.

### Known issues

- A spline drawn across a curved surface sinks into it, leaving only the ends visible.
- Dropping a row on the middle of a shape groups the two, as desktop does; easy to do by accident by touch.
- Holding still for a second and then dragging opens the menu instead of dragging.
- With Local axes and Snap both on, a move can drift off the tilted axis.
- At 384 the model visibly builds up when opened or undone; a drag on Mushroom takes about 0.9 s per update.
- A save on the tablet replaces the desktop's thumbnail, so sync uploads it each time.
- Library folders can't be renamed or deleted; a rename that only changes letter case is probably refused.

## Night run (2026-12-10)

Kept as history. Its "Fix first" item is fixed (dfadb13).

All 14 tasks of `docs/android-night-plan.md` are built, on branch `android-spike`, local only (nothing pushed or
merged). 49/49 mobile tests pass. The tablet has the final build, also in `mobile/dist/geode_mobile.apk`; the S25 Ultra
still has an older one (9423ba7). Your `ToyRobot.sdf` on the tablet is byte-identical to before the autosave work.

**Fix first:** a finger swipe that starts on an inspector number changes the value instead of scrolling, and autosave
writes it to your file 3 s later. Undo brings it back while the app is open.

### Try these on the tablet

1. **Two fingers:** drag to pan, pinch to zoom, lift one finger mid-pinch (no jump?), two-finger tap = undo, three =
   redo. None of this can be faked over USB.
2. Pen: pick a shape and drag it in one stroke; then Move, Rotate and Scale on the gizmo; the plane squares; `#` snap.
3. Place: turn it on, tap a surface with the pen, drag to size. A finger should still orbit.
4. New, Save as, wait a few seconds, swipe the app away, reopen: same file, edit still there.
5. Tree and inspector: add a group, reorder, move to another layer, change colour, operation, blend, repetition.
6. Does dragging at 384 feel acceptable? And orbiting: it swung between 30 and 60 fps in faked-swipe measurements.

### Done, task by task

| Task | Commits | Checked | Not checked |
|---|---|---|---|
| 1 one edit path | c64d30f | partial = full remesh (55,788 / 63,596 triangles), tablet pen drag | |
| 2 shape tree | e014988 | row = picked node (test), screenshots | some tree buttons not tapped on tablet |
| 3, 8 inspector | 7a00c3c, 228c2f0, 89666b8 | scripted edits, saved, desktop `--describe` | group inspector on tablet |
| 4 context actions | c734d1b | scripted add/duplicate/delete, `--validate` | |
| 9 tree and layers | 2c3d992, 9423ba7 | `Doc` tests, `--validate` | 9423ba7 on tablet |
| 5 rotate, scale | b52445e, 196f5ae | tests through groups, pen and finger drags on tablet | |
| 10 planes, camera | 22c4cf4 | test, plane drag keeps third axis, camera buttons | two-finger pan/pinch |
| 7 colours | ba037bd, 02bb1b8 | compared with file colours (`--preview` is grey) | dragging a paint shape live |
| 6 lossless | 831adc3 | all six examples round-trip with no JSON difference | |
| 11 per-chunk lists | 5ff1180, a337fb2 | meshes equal whole-scene sampling, desktop and tablet | splines, multi-layer |
| 12 files, autosave | 86c0ffa, 9e10aa8 | tests; tablet edit, force-stop, reopen; conflict warning | "Load disk version" tap, save on focus loss |
| 13 place on surface | 87e467c | pen tap and drag land on the surface (`--describe`) | real pen |
| 14 idle, fps cap, snap | beb2481, d473268, 5c9e4d5 | 0 frames in 10 idle s; 30 cap holds; snapped drag | 90 cap on a 120 Hz screen |

Bugs found and fixed during the night:
- Launch opened the bundled ToyRobot with your own file's save path, so Save would have overwritten it (1edd9e3).
- A drag that also selected its shape was dropped when the inspector opened, leaving dark lines on the model (64cff23).
- The Samsung taskbar covered the bottom of the app (9ef759a).

### Speed on the tablet

- Drag update at 160: about 31-36 ms with colour (colour adds about 5.5 ms).
- At 384 (ToyRobot): drag 117 ms (was 129), full mesh about 1.5 s (was 2.0). Snowman: drag unchanged, full mesh -14%.
- Next lever: the fixed cost of each GPU round trip (new buffers and a blocking readback three times per update).
- **Don't merge the compute passes in `gpu_sampler.rs`:** on the tablet's Adreno driver, several dispatches in one pass
  silently lose chunks. Desktop tests don't catch it.

### Choices made without you (change any)

- Move and rotate use world axes (desktop rotates about the shape's own axes). Rings and plane squares seen edge-on hide.
- The selected shape is drawn in the desktop's orange, which is close to ToyRobot's orange panel.
- Autosave 3 s after the last change and on leaving the app. New writes its file immediately.
- Camera buttons are text. Frame cap defaults to 60. Snap starts off; steps 0.05 and 15 degrees.
- A placed shape goes at the end of the hit layer, not into the hit shape's group.

### Your call

- Push the branch, or keep it local a while longer?
- The layout is getting crowded: two header rows, four rows of tree buttons, and the context bar and camera column over
  the view. Worth a design pass before more features, and a phone layout doesn't exist yet.

### Known issues

- New shapes added from the context bar are large and land inside the model.
- With the soft keyboard open, the camera buttons overlap the context bar. A stylus tap on a field opens Samsung's
  handwriting strip.
- The colour swatch looks lighter than the surface; the picker's copy button has a missing glyph.
- A group whose origin is far from its children shows its rotate/scale gizmo away from the shape.
- Mushroom at 384 may be slow enough for Android's "not responding" dialog (seen once under a diagnostic).
- An edit made within 3 s of the app being killed can be lost if the leaving-the-app save doesn't run.

### Screenshots

In `C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad\`:
`C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad\t_rotated_fix.png`,
`C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad\d_tablet_mushroom.png`,
`C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad\f_t12_drag.png`,
`C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad\g_t13_snapped.png`.

## The spike (2026-12-09)

`mobile/` (its own Cargo workspace; the desktop crate is untouched) is the phase 1 + 2 spike. It shares the desktop's
`sdf_file.rs`, `sdf_model.rs` and `composer_sdf_lib.wgsl` through `#[path]`/`include_str!` until phase 0 splits a core
crate out.

- `chunks.rs`: surface nets in 32^3 chunks on one lattice; a chunk owns the edges starting in it, so chunks share no quad
  and meet with identical vertices (unit test: a chunked sphere is closed).
- `gpu_sampler.rs` + `chunk_sampler.wgsl`: the Composer's interpreter sampled per lattice point (with
  `file_scene_marked_culled`), read back, nets on the CPU in parallel.
- `viewport.rs`: chunk meshes drawn in egui's pass (depth 32), orbit by drag, zoom by pinch/wheel, six bundled examples.
- App tabs: View, and Input (every pointer/touch event, for the stylus question).
- `mesh_bench FILE.sdf [OUT.obj] [--res N]` times it. Desktop, 256 cells: GPU samples 18-33 ms vs CPU 0.4-2 s, nets
  8-10 ms, remeshing 8 chunks 1-2 ms (CPU: 30-170 ms). GPU and CPU samples agree to 7e-7, no sign flips. The bounds tests
  made no difference on the desktop GPU; per-chunk shape lists only if the device says so.

Toolchain (user folder, no admin): `%USERPROFILE%\Android` holds jdk17 and the SDK (platform 34, build-tools 34, NDK
27.2.12479018); `cargo-apk`, target `aarch64-linux-android`. `mobile/build-apk.ps1 [-Install]` builds (and installs and
starts over USB). Release APKs are signed with the debug key. `GEODE_MOBILE_SHOT=out.png` makes the desktop build save a
screenshot and quit.

First device run: enable USB debugging, `build-apk.ps1 -Install`, `adb logcat -s geode` for panics and GPU errors (also
shown on screen). Check: the robot appears and orbits; timings in the header at 160 and 256; pause/resume the app; on the
Input tab, pen hover, pressure (`force`), side button and pen vs finger.

Against the ray marcher (desktop GPU, 1000x1000, median of 9; `bench_composer_view` vs `mesh_bench`, which draws the
same way):

| File | Ray marcher, per frame (culled) | Mesh: draw per frame | Mesh: build at 160 / 256 | Remesh 8 chunks |
|---|---|---|---|---|
| ToyRobot (9 shapes) | 1.4 ms | 0.1 ms | 8 / 25 ms | 1.2 ms |
| DemoCharacterOutfit01 (63) | 16.7 ms | 0.1 ms | 13 / 37 ms | 1.8 ms |
| Willow01 (39) | 12.7 ms | 0.1 ms | 13 / 40 ms | 1.3 ms |

The ray marcher pays its cost on every frame and grows with shapes x pixels; the mesh pays about two ray-marched frames
once, then drawing is at the timer's floor (0.1 ms is mostly submit and wait). An edit that touches a few chunks costs
less than one ray-marched frame. On a phone GPU (several times slower, and worse at the interpreter's loop) the ray
marcher would be well under 30 fps for the outfit; the mesh view should not care.

First device run (Galaxy Tab S7 FE, SM-T733, Android 14, Snapdragon 778G, Adreno 642L, Vulkan): installs and runs, the
Composer's interpreter compiles and runs as a compute shader, meshes draw with depth, no errors in logcat. The status bar
covered the top row and took its taps, so the app is full screen now (manifest theme). Whole-model meshing:

| Model, resolution | Chunks | Triangles | GPU samples | Nets (CPU) |
|---|---|---|---|---|
| ToyRobot, 160 | 23 | 58k | 150-165 ms (desktop 9) | 18-29 ms |
| Rook, 160 | 35 | 62k | 121 ms | 10 ms |
| Lamp | 25 | 48k | 214 ms | 14 ms |
| Snowman, 384 | 191 | 397k | 893 ms | 65 ms |

Sampling is about 15x slower than the desktop GPU: a whole-model remesh is fine on load or on a resolution change but
not per frame. While dragging, remesh only the dirty chunks at half resolution (8 chunks at 160 is about 50 ms by these
numbers), and per-chunk shape lists are now worth measuring here. Surface nets rounds sharp creases (Rook's rings
show stair-stepping at 160); dual contouring stays on the list.

Stylus test on the Tab S7 FE (the main risk). The digitizer (`sec_e-pen`, from `getevent`) reports pressure (0-4095),
hover distance, tilt x/y and the side button (`BTN_STYLUS`). What reaches egui through winit 0.30:

| | Hardware | egui |
|---|---|---|
| Pen touch and drag, position | yes | yes, as `Touch` |
| Pressure | yes | yes, `force` 0..1 |
| Hover | yes (the system draws a cursor) | no events at all |
| Side button | yes | no |
| Tilt | yes | no |
| Pen vs finger | yes (tool type) | no: same `Touch` events, no tool type |

So the fallback is needed: winit's Android backend handles touch actions only and drops `ACTION_HOVER_*`, the button
state and `getToolType`. Options: patch winit (a `[patch]` of its Android backend, forwarding hover as cursor moves
and tool type/buttons/tilt through a side channel), or the thin Kotlin layer from the plan forwarding raw `MotionEvent`s.
Either way egui keeps the finger input it already gets.

Done: `mobile/patches/winit` (winit 0.30.13 with a "Geode patch", wired in by `[patch.crates-io]`) sends hover as
`CursorEntered`/`CursorMoved`/`CursorLeft`, so egui sees pen hover as pointer movement, and adds
`winit::platform::android::pen` (`state()`: tool, hovering, side buttons, pressure, distance, tilt, orientation;
`tool_of(touch_id)`: finger or pen per touch). Verified on the Tab S7 FE: hover moves, hover state, tilt, side button
while hovering and while touching, stylus touches labelled Stylus, finger touches labelled Finger (a finger reports pressure 1.0 and tilt 0: read pressure
only from the pen). The main risk of the plan is resolved without Kotlin.

Galaxy S25 Ultra (SM-S938B, Android 17, Snapdragon 8 Elite, Adreno 830, Vulkan; screen set to 1080x2340): runs, no
errors. Pen: hover, hover state, tilt, Stylus and Finger touches all arrive. Its S Pen has no side button and neither
device's pen has an eraser end, so the side button is a tablet-only modifier: on the phone the same actions need the
thumb bar or a long press. Whole-model meshing (single runs; the GPU clock ramps, so the same remesh measured 12 and
49 ms):

| Model, resolution | Triangles | GPU samples, S25 Ultra | Tab S7 FE | Nets, S25 Ultra |
|---|---|---|---|---|
| ToyRobot, 160 | 58k | 12-49 ms | 150-165 ms | 5-6 ms |
| ToyRobot, 256 | 148k | 156 ms | | 18 ms |
| ToyRobot, 384 | 332k | 358 ms | | 21 ms |
| Rook, 160 | 62k | 46 ms | 121 ms | 5 ms |
| Lamp, 160 | 48k | 63 ms | 214 ms | 7 ms |
| Snowman, 384 | 397k | 282 ms | 893 ms | 21 ms |

The phone samples about 3x faster than the tablet; at 160 it remeshes a whole model in roughly a frame or three, the
tablet does not. Dirty-chunk remeshing while dragging is still the design: the tablet is the slower target.

Editing loop (phase 3 start, `edit.rs` + `viewport.rs`): the pen (left mouse on desktop) picks by sphere tracing the CPU
field and `LayerField::owner`, tints the selected node's surface, and drags it in the view plane (`Doc::move_node` takes
the delta through the layer and group frames; unit test). Fingers orbit; a gesture that ever had two fingers only zooms
(egui reports the first finger of a pinch as a drag, which pitched the camera). Each frame of a drag remeshes the chunks
whose centre is within a chunk radius plus the node's blend of the node's own surface, before or after the move; those the
whole field now leaves empty are dropped unsampled. Checked on desktop: moving ToyRobot's body remeshes 38 chunks in
7.5 ms, and a full remesh on the same lattice gives the same 55,788 triangles. Undo/redo (whole-file snapshots), Save
to the opened file or `<files dir>/<name>.sdf`; the files dir is the app's `Android/data/no.geode.mobile/files` (copy
`.sdf` files in over USB), listed beside the examples. On the Tab S7 FE: moving the antenna ball remeshes 6 chunks in
32 ms, the body 23 chunks in 53 ms (about 19 updates a second; usable, not yet smooth). A ToyRobot saved on the tablet
differs from the example only in the moved shapes' positions (24 numbers) and passes desktop `geode --validate`.
While the pen is down each move is meshed at half resolution (16 cells of twice the size per chunk, 1/8 of the
samples; the fine meshes under it hidden), and every chunk the drag changed is remeshed at full resolution when the pen
lifts. Sampling cost is per sample (about 4 ms per 35^3 chunk on the Tab S7 FE, no fixed latency to speak of), so the first
try, coarse chunks covering 2x2x2 fine ones, sampled more than it saved. Tab S7 FE, ToyRobot body at 160 (Bench button,
ten scripted moves): a move 50 -> 21 ms (samples 15, nets 2, emptiness test 2, tint and upload 2); pen lift 110 ms once.
Then: a two-finger tap undoes and a three-finger tap redoes (`Taps`: all fingers up within 0.35 s, none moved over 20
points; unit test), with a short note over the view; the selected shape has a move gizmo (x/y/z arrows from the middle
of its visible surface, tips grabbed within 32 points by pen, finger or mouse, moving along that axis; its centre moves the shape in the view
plane, so fingers can move shapes too); a tap with any tool selects (a finger drag still orbits); the header uses
the desktop's icons through `src/icons.rs` (`egui_extras` svg). All three used on the Tab S7 FE.

Not done: remeshing only the chunks an edit touches (needs editing, phase 3), half resolution while dragging.

Target devices: Galaxy Tab (S Pen) and Galaxy S25 Ultra (S Pen). The pen is the main input.

## Scope

In: shapes, groups, modes and blends, mirror, splines, repeats, layers, reference images, reference meshes, undo.
Optional: paint editing (paint data is always kept and written back unchanged).
Out: noise, landscape, mesh graphs, quad meshing, baking.

Files are `.sdf`, read and written losslessly so desktop Geode opens them exactly. SDF Modeler compatibility is nice to
have, not required.

## Rendering: chunked meshing, not ray marching

The desktop Composer ray-marches every pixel every frame, evaluating the whole shape tree (`composer_view.wgsl`,
`composer_sdf_lib.wgsl`, up to 4096 ops). On a phone that costs pixels x steps x shapes even when only the camera moves.
Mobile meshes on edit and draws triangles otherwise: orbiting is cheap, and an idle view costs nothing.

1. Space is split into chunks (about 32^3 cells); each chunk keeps its own mesh.
2. An edit marks dirty chunks: the shape's old and new bounds, grown by its blend radius (a group: the group's bounds).
3. Each chunk gets its own list of shapes whose bounds touch it, so it evaluates only those. On mobile GPUs this is the
   biggest win: interpreter loops over every op are slow there.
4. Surface nets (as `src/sdf_mesh.rs`), ported to a compute shader.
5. While dragging: dirty chunks at half resolution; refine when the pen lifts.
6. Per vertex: normal from the SDF gradient, paint colour, owner shape id (selection highlight and picking).
7. Later if needed: dual contouring for sharp edges, finer chunks near the camera.

Built and measured on desktop first; it may also become a fast viewport option there.

## Tech stack

- Rust + egui + wgpu, as desktop (keeps iOS open). Vulkan first, GLES 3.1 fallback.
- A shared core crate used by desktop and mobile: `sdf_model`, `sdf_file`, `sdf_spec`, surface nets, the WGSL SDF library,
  the library model.
- Android build: cargo-ndk + Gradle.
- Mobile GPU limits to respect: storage buffers per stage, workgroup sizes, driver quality on cheaper devices.

**Main risk:** whether winit/egui on Android passes pen hover, pressure, side button and pen-vs-finger. Checked in the
first Android spike. Fallback: a thin Kotlin layer that forwards raw `MotionEvent`s to Rust; everything else stays Rust.

## Input

The pen edits, fingers move the camera. No mode switching, palm rejection for free.

| Input | Action |
|---|---|
| Pen hover | Highlight what is under the pen; show snap targets |
| Pen tap | Select |
| Pen drag on gizmo | Move / rotate / scale, with snapping |
| Pen tap on surface (add tool) | Place shape aligned to the surface normal; drag sets size |
| Pen stroke (spline tool) | Draw a spline: the stroke is fitted to Bezier control points; radius from the panel |
| Pen button + drag | Orbit, or a quick alternate mode (decide later) |
| Pen long-press | Radial menu: mode, mirror, duplicate, delete |
| 1-2 fingers | Orbit, pan, zoom |
| 2-finger tap / 3-finger tap | Undo / redo |
| Thumb bar (tablet, left edge) | Hold modifiers: snap off, symmetry, fine adjust |

## Layout

Later: a left-handed mode that mirrors the thumb bar (undo, redo, move, rotate, scale, place; today bottom left).

Same widgets, arranged per device.

- **Tablet:** viewport, thumb bar, tree drawer that can stay open, parameter sheet docked to the side.
- **Phone:** viewport, context toolbar at the bottom, bottom sheet with peek and full states, tree in a drawer.
- Context toolbar follows the selection: a shape gives mode, blend, mirror, duplicate, delete; nothing selected gives
  add shape.
- Sliders support relative drag and tap-to-type for exact numbers. Undo and redo are always visible.
- Icons: the desktop app's, Google Material Symbols Rounded (Apache 2.0) from Iconify, drawn white and tinted at use.
  Reuse `assets/ui_icons/*.svg` and `src/icons.rs` (`icons::source(name)`) as they are, through the core crate (phase 0)
  or the same `#[path]` sharing; fetch any new icon from Iconify's `material-symbols` set, Rounded variant, into the
  same folder so both apps get it.

## Library and sync

The shared library lives on Google Drive (`GeodeLibrary`). Drive on Android is not a folder, and its document provider
does not give access to whole folders, so:

- **Now:** a sync app (Autosync for Google Drive, FolderSync) mirrors `GeodeLibrary` to a local folder, both ways. The
  app reads and writes that folder only. No Google login code; works offline.
- **Later, if the app is ever shared:** the Drive API in-app (OAuth, a Google Cloud project).

The app has a library view (same layout as desktop: SDFs, references beside them, thumbnails), opens the last file on
launch and autosaves. A sync app does not merge, so the app warns when a file changed on disk since it was opened.

## Power

Battery life matters as much as frame rate.

- **No frame without a change.** Redraw only while something moves (orbit, drag, a remesh landing) and stop at once
  after; a static view draws nothing. The spike already only repaints on input in the View tab.
- **Frame cap while moving**, a preference: 30 / 60 / 90 fps (90 on the S25 Ultra and Tab panels that do 120). Remeshing
  during a drag runs at most once per frame too.
- **Power profiles**: separate settings for on battery, on the charger, and in battery saver, e.g. 60 fps and full
  resolution refine when plugged in, 30 fps and a lower drag resolution in battery saver. All three are readable
  without permissions: `PowerManager.isPowerSaveMode()` and its change broadcast, the sticky `ACTION_BATTERY_CHANGED`
  intent (plugged, level), and `PowerManager.getCurrentThermalStatus()` (API 29) or the NDK's `AThermal_*` (API 30) to
  back off when the device runs hot. Reached from Rust through JNI (`ndk-context` gives the VM and activity).
- Measure it: frame time and battery drain per minute of orbiting, on both devices, in phase 6.

## Phases

0. **Core crate split** (desktop only, no behaviour change): model, lossless file round-trip tests, spec, WGSL library,
   library model (folder layout, thumbnails, change check).
1. **Chunked GPU meshing viewport on desktop,** measured against the ray marcher.
2. **Android spike:** build pipeline, stylus input test (hover, pressure, button), open a `.sdf` and orbit it on both
   devices.
3. **Core editing:** selection, gizmo, parameters, undo, layers.
4. **Stylus tools:** surface placement, spline drawing from strokes, radial menu.
5. **References:** images (textured planes) and meshes (ghost material).
6. **Polish:** phone and tablet layouts, library view and sync conflict warning, power preferences (fps cap, battery/charger/saver
   profiles, thermal back-off; see Power).
7. **Optional:** paint editing, iOS.
