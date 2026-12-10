# Geode Mobile: unattended day plan (2026-12-10)

Running since 07:33. Manager: follow "Manager rules" in docs/android-night-plan.md (no wrap_up until every phase is done or
recorded as failed; check get_usage about every 30 minutes, pause near 85% of the 5-hour window; send screenshots with
SendUserFile). Scratchpad: `C:\Users\Nemi\AppData\Local\Temp\claude\s\029597678456\scratchpad`. Finish with a
"Current state" section at the top of docs/android-plan.md.

"Rules for the night" and "Manager rules" in `docs/android-night-plan.md` apply as written (local commits only, one
Sonnet agent per phase, check every task, never overwrite the user's files, back up the tablet's files first). New
tests run on the tablet (`R52TA0GLT6L`); the phone only for phase C.

## Phases, in order

### A. Bugs
- A finger swipe starting on an inspector number must scroll, not change the value (autosave writes it to the file).
- Crash when the app is started again while still in memory (`WinitEventLoop(RecreationAttempt)`, lib.rs `android_main`).
- New shapes are too big and land inside the model.
- The colour swatch looks lighter than the surface; the picker's copy button has a missing glyph.
- A group whose origin is far from its children shows its rotate/scale gizmo away from the shape.

**Check:** a test or a scripted tablet run for each.

### B. Library and files (replaces the file row in the header)
- A browser as the desktop's library drawer (`src/library.rs`): cards with thumbnails (`name.sdf.png` beside the file,
  written on save, the same files the desktop writes), folders, search, new, rename, duplicate, delete (with a confirm).
- The library folder is a setting. Default `/storage/emulated/0/GeodeLibrary` when it exists (needs Android's "All files
  access", asked for from inside the app), else the app's own folder as today. The browser shows the full path.
- Offer to copy the files now in the app's own folder into the library; never move or delete them.
- Drive: a sync app on the device mirrors `GeodeLibrary` to that folder (the user sets it up; Android's Drive app gives
  no folder access). Test with a folder of copies pushed over adb, not the user's library.

**Check:** unit tests for listing, rename, delete and thumbnail names; on the tablet, open, save and see the thumbnail.

### C. Phone layout, upright
Plan `## Layout`, Phone: view on top, thumb bar at the bottom, a bottom sheet with peek and full states holding the
outliner and the inspector as two tabs, the library full screen. Chosen by screen shape; the tablet layout (and the
scaled one in phone landscape) stays as it is.

**Check:** screenshots on the phone upright and sideways, and the tablet unchanged. If the phone is not connected or its
screen is locked, check on desktop at 384 x 832 points and say so.

### D. Reference model
- The desktop's reference (`src/composer_reference.rs`): a mesh drawn beside the composition, never saved into it, with
  show/hide, size, position and see-through.
- A built-in human from `H:\My Drive\GeodeLibrary\Reference\CharacterPreview.fbx` (3.9 MB), converted at build time to a
  compact mesh bundled in the app. Read it only.
- Load other meshes from the library's `Reference` folder (the formats of `src/meshformats.rs`).

**Check:** screenshot with the human beside a model; a saved `.sdf` is unchanged by the reference.

### E. Outliner
Collapse groups, drag to reorder or drop into a group or layer, select several and edit them together, delete a layer.

**Check:** `Doc` unit tests; undo restores the file exactly.

### F. Splines
Add a spline, add and delete points, move points with the gizmo, radius in the inspector; draw one with a pen stroke.

**Check:** saved file passes desktop `--validate` and `--preview` shows the spline.

### G. Pen tools and desktop odds and ends
Long-press menu (operation, mirror, duplicate, delete), highlight under the hovering pen, gizmo along the shape's own
axes or the world's, colours on/off, export the visible layers as OBJ or PLY into the library.

### H. Speed
The fixed cost of each GPU round trip while dragging; Mushroom at 384 must not trigger "app not responding". Keep one
compute pass per dispatch (Adreno loses chunks otherwise).

### I. Battery
Frame cap per profile (charger, battery, battery saver), back off when the device runs hot (plan `## Power`).

## Not today
Splitting out the shared core crate (changes the desktop app), paint editing, left-handed mode, iOS.

## Log
- 07:33 Run started (5-hour 16%, resets 12:30 local; weekly 21%). Tablet files backed up in scratchpad/tablet_backup_day
  (ToyRobot.sdf 6bc240f1, Untitled.sdf f234e39b, bla.sdf c2419b85). Phase A started.
- 07:55 Phase A done (dfadb13 inspector swipe, ccd2705 restart crash, 4d55d8f save on leaving never ran on Android:
  winit patch, b06b4f8 new shapes, 444b9a6 colour picker, b09beaa group gizmo); 55/55 tests; user files unchanged.
  Not checked: finger sideways drag and tap-to-type on tablet. 5-hour 28%. Phase B started.
- 08:16 Phase B done (130be3c icons, eb1fd7a browser + library folder, 38028ee, 49327ce); 64/64 tests; user files
  unchanged. User steps to connect Drive: sync app mirrors GeodeLibrary to /storage/emulated/0/GeodeLibrary, then in the
  app Files > Allow access to all files (not granted by us; nothing with it granted is tested). Open: autosave rewrites
  the thumbnail (sync uploads it each time); folders can't be renamed or deleted. 5-hour 40%. Phase C started.
- 08:25 Phase C done (9c370bc, new mobile/src/phone.rs); 67/67 tests; tablet unchanged. **Phone not connected: not
  installed or tried there** (install mobile/dist APK when it is back). 5-hour 47%. Phase D started.
- 08:37 Phase D done (921e5fa, 25bfea3: built-in human 18k triangles, library Reference folder OBJ/FBX); 74 tests;
  user files unchanged. 5-hour 55% (resets 12:30). Phase E started.

For each next agent prompt (survives compaction): worktree E:/_Noiser/.claude/worktrees/android-spike; Sonnet,
background; read this plan + Rules for the night; build `cargo build --release --manifest-path mobile/Cargo.toml`,
tests `cargo test --release --manifest-path mobile/Cargo.toml --lib`; desktop shot env GEODE_MOBILE_FILES/DEMO/SHOT/OPEN/SIZE;
APK `mobile/build-apk.ps1`, copy to mobile/dist, `adb -s R52TA0GLT6L install -r`; user files in
/sdcard/Android/data/no.geode.mobile/files must keep md5 (ToyRobot 6bc240f1da3bfc21875e0b9c04d2f8aa, Untitled
f234e39bae2cf2ffbbe17447c9ad71eb, bla c2419b853b435698ba3e848c64b6a464), test only on NightTest* files; commits end
with "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"; short final report with screenshot paths.

- 08:54 Phase E done (0feace9 collapse, 18b2b25 delete layer, 1fcf698 drag rows by a handle, 17304c9 select several,
  f04b3e6 and a follow-up fix); 80/80 tests; user files unchanged. Not tried on tablet: drop into group/layer; editing,
  duplicating, deleting several. Open: dropping on a shape's middle groups both (easy by accident on touch); status line
  says "selected 2 selected"; desktop crate not rebuilt after the new icons.rs lines. 5-hour 64%. Phase F started.
- 08:59 Phase F done (64dfa08 points in tree/inspector, add, delete, move; 27e7d20 pen stroke); 83/83 tests; partial
  remesh equals full; --validate and --preview ok; tablet: stroke drawn, point dragged; user files unchanged. Not tried
  on tablet: add/delete point buttons, finger orbit with the draw tool on.
- 09:00 Phase F done (64dfa08 splines, 27e7d20 draw with the pen, cf122ef duplicate in place [user asked, mid-run]);
  83/83 tests; user files unchanged. 5-hour 71% (resets 11:30 local). Phase G split: G1 now (small: a drag on a fresh
  duplicate must move the copy, gizmo local/world, colours toggle), G2 after the reset (long-press menu, hover
  highlight, export mesh), then H, I, then the report.
- 09:03 User asked (added to G1): colour-code outliner groups (top-level groups cycle red, green, blue, cyan, magenta,
  yellow; sub-groups get variations).
- 09:04 G1 done (440a80b drag moves the duplicate, 0940074 World/Local gizmo, 05f7275 Colours toggle, 3ec4ae5 group
  colours); 86 tests; on the tablet. Open: Local + Snap can drift off the tilted axis; phone thumb row has 9 small
  buttons. Pausing for the usage reset (11:30), then G2 (long-press menu, hover highlight, export mesh), H, I, report.
- 11:44 G2 done (0da402e long-press menu, 1e20828 + 62e889d hover tint, 7d53e5e export OBJ/PLY to <library>/Export);
  89 tests; user files unchanged. Nothing tried on the tablet (locked). Export runs on the UI thread, time unmeasured.
  5-hour 8%. Phase H started.
- Phase H done (f7d06b5, 8ad8aa5, 2f4192b); 90 tests; user files unchanged; tablet chunk/triangle counts unchanged.
  One of three GPU round trips gone: ToyRobot 160 drag update 39 -> 35 ms; Mushroom 384 move 963 -> 883 ms. Heavy meshing
  split across frames: longest block 3 s -> 0.2 s (full mesh total 3.1 -> 3.5 s). Export at 384: under 0.4 s. Open: model
  builds up visibly on open/undo; undo or file switch mid-mesh not tried; switching mid-mesh skips the thumbnail; next
  lever is reusing the readback buffer. Phase I started.
- Phase I done (d2d81f8): fps cap per power state (default 90/60/30), heat caps at 30; idle screen draws 0 frames in 10 s;
  92 tests; user files unchanged. The tablet has battery saver on while plugged in, so it runs at 30. Not checked live:
  unplugged, saver off, thermal.
- All phases done. One more pass: try on the tablet what was only tested in code, then the report.
- Tablet check done: all untried features work, no crashes; c1eecc9, e7a7153 (status texts). Day run finished; report at
  the top of docs/android-plan.md.
