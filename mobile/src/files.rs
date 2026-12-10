//! New, Save as, autosave, the file opened at launch, and the warning when a file changed on disk (a sync app).

use crate::edit::Doc;
use crate::sdf_file::{Assembly, SdfFile};
use crate::{Spike, example_save_path, files_dir};
use eframe::egui;
use eframe::egui_wgpu;
use std::path::{Path, PathBuf};

/// Where the path of the open file is written down: set on Android; on desktop `.last` in the files folder.
pub static LAST: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub(crate) fn last_note() -> PathBuf {
    LAST.get().cloned().unwrap_or_else(|| files_dir().join(".last"))
}

/// The frame caps chosen last, kept beside the note of the last file.
pub(crate) fn saved_caps() -> [u32; 3] {
    crate::power::parse_caps(&std::fs::read_to_string(last_note().with_file_name("fps")).unwrap_or_default())
}

pub(crate) fn save_caps(caps: [u32; 3]) {
    let note = last_note().with_file_name("fps");
    if let Some(dir) = note.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(note, caps.map(|c| c.to_string()).join(" "));
}

/// The lighting or matcap chosen last, by name.
pub(crate) fn saved_shading() -> usize {
    crate::shading::named(&std::fs::read_to_string(last_note().with_file_name("shading")).unwrap_or_default())
}

pub(crate) fn save_shading(name: &str) {
    let note = last_note().with_file_name("shading");
    if let Some(dir) = note.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(note, name);
}

/// Whether screen-space occlusion, curvature and baked occlusion are on; all until switched off.
pub(crate) fn saved_effects() -> [bool; 3] {
    let saved = std::fs::read_to_string(last_note().with_file_name("effects")).unwrap_or_default();
    [0, 1, 2].map(|i| saved.as_bytes().get(i) != Some(&b'0'))
}

pub(crate) fn save_effects(on: [bool; 3]) {
    let note = last_note().with_file_name("effects");
    if let Some(dir) = note.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(note, on.map(|b| if b { "1" } else { "0" }).concat());
}

/// The file noted down last, if it is still there and reads.
fn last_file(note: &Path) -> Option<PathBuf> {
    let path = PathBuf::from(std::fs::read_to_string(note).ok()?);
    SdfFile::load(&path).is_ok().then_some(path)
}

/// A typed file or folder name; names that would leave the folder or hide the file are refused.
pub(crate) fn clean_name(typed: &str) -> Result<&str, String> {
    let name = typed.trim();
    let name = name.strip_suffix(".sdf").unwrap_or(name).trim_end();
    if name.is_empty() || name.starts_with('.') || name.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)) {
        return Err("Type a name, without / \\ : * ? \" < > | and not starting with a dot".into());
    }
    Ok(name)
}

/// The file a typed name means in `dir`.
fn named(dir: &Path, typed: &str) -> Result<PathBuf, String> {
    Ok(dir.join(format!("{}.sdf", clean_name(typed)?)))
}

/// A new file: one layer with one sphere, the scene settings of a bundled example.
pub(crate) fn new_scene() -> Result<SdfFile, String> {
    let mut file = SdfFile::from_json(crate::viewport::EXAMPLES[1].1)?;
    file.assemblies = vec![Assembly { resolution: 6, shapes: vec![crate::edit::new_shape("sphere")], extra: Default::default() }];
    file.layers.truncate(1);
    let layer = file.layers.first_mut().ok_or("no layer")?;
    (layer.name, layer.assembly, layer.hidden) = ("Layer 1".into(), 0, false);
    (layer.position, layer.rotation, layer.scale) = ([0.0; 3], [0.0; 3], [1.0; 3]);
    Ok(file)
}

impl Spike {
    /// The file open when the app was last used, else the first example.
    pub(crate) fn open_last(&mut self, rs: &egui_wgpu::RenderState) {
        match last_file(&last_note()) {
            Some(path) => self.open_file(rs, &path),
            None => self.open_example(rs, 0),
        }
    }

    /// Saves the open document before another takes its place. False when it could not be saved: it stays open.
    pub(crate) fn flush(&mut self) -> bool {
        let Some(v) = &mut self.view else { return true };
        if !v.doc.dirty || !v.doc.changed() {
            return true;
        }
        match v.doc.save() {
            Ok(()) => true,
            Err(e) => {
                self.status = Some(e);
                false
            }
        }
    }

    pub(crate) fn new_file(&mut self, rs: &egui_wgpu::RenderState, folder: &Path) {
        if !self.flush() {
            return;
        }
        let path = example_save_path(folder, "Untitled", |p| p.exists());
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        match new_scene() {
            Ok(file) => {
                let mut doc = Doc::new(&name, file, path);
                let saved = doc.save();
                self.open(rs, doc);
                self.status = saved.err();
            }
            Err(e) => self.status = Some(e),
        }
    }

    /// Under the header: the Save as name field (at the top, clear of the soft keyboard) and the changed-on-disk warning.
    pub(crate) fn file_rows(&mut self, ui: &mut egui::Ui, rs: &egui_wgpu::RenderState) {
        let Some(v) = &mut self.view else { return };
        if let Some(name) = &mut self.save_as {
            let (mut save, mut cancel) = (false, false);
            ui.horizontal_wrapped(|ui| {
                ui.label("Save as");
                let hint = format!("{} copy", v.doc.name);
                let width = 320f32.min(ui.available_width() - 8.0);
                let field = ui.add_sized([width, crate::panels::ROW], egui::TextEdit::singleline(name).hint_text(&hint).align(egui::Align2::LEFT_CENTER));
                // Ready to type as soon as it opens.
                let id = egui::Id::unique("save as focused");
                if !ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
                    field.request_focus();
                    ui.data_mut(|d| d.insert_temp(id, true));
                }
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let size = egui::vec2(90.0, crate::panels::ROW);
                save = ui.add(egui::Button::new("Save").min_size(size)).clicked() || enter;
                cancel = ui.add(egui::Button::new("Cancel").min_size(size)).clicked();
                if save && name.trim().is_empty() {
                    *name = hint;
                }
            });
            if save {
                // Beside the open file.
                let folder = v.doc.path.parent().map_or_else(crate::browser::sdf_dir, Path::to_path_buf);
                match named(&folder, name).and_then(|path| v.doc.save_as(path)) {
                    Ok(()) => {
                        self.status = Some(format!("saved {}", v.doc.path.display()));
                        cancel = true;
                    }
                    Err(e) => self.status = Some(e),
                }
            }
            if cancel {
                self.save_as = None;
                ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique("save as focused")));
            }
        }
        if !v.doc.conflict {
            return;
        }
        let (mut load, mut copy) = (false, false);
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(ui.visuals().warn_fg_color, format!("{}.sdf changed on disk since it was opened. Nothing is saved over it.", v.doc.name));
            let size = egui::vec2(160.0, crate::panels::ROW);
            load = ui.add(egui::Button::new("Load disk version").min_size(size)).on_hover_text("Undo brings yours back").clicked();
            copy = ui.add(egui::Button::new("Save mine as a copy").min_size(size)).clicked();
        });
        if load {
            match v.doc.load_disk() {
                Ok(()) => {
                    v.reload(rs);
                    self.status = Some("loaded the version on disk (undo brings yours back)".into());
                }
                Err(e) => self.status = Some(e),
            }
        }
        if copy {
            let folder = v.doc.path.parent().map_or_else(crate::browser::sdf_dir, Path::to_path_buf);
            let path = example_save_path(&folder, &v.doc.name, |p| p.exists());
            self.status = Some(match v.doc.save_as(path) {
                Ok(()) => format!("saved {}", v.doc.path.display()),
                Err(e) => e,
            });
        }
    }

    /// Every frame: autosaves when due (or as the app loses the focus: it may be killed in the background), looks for a
    /// change on disk, writes the picture of a file just saved, and notes the open file for the next launch.
    pub(crate) fn keep_files(&mut self, ctx: &egui::Context, rs: Option<&egui_wgpu::RenderState>) {
        let (now, focused, down) = ctx.input(|i| (i.time, i.focused, i.pointer.any_down()));
        let (lost, regained) = (self.focused && !focused, !self.focused && focused);
        self.focused = focused;
        if regained {
            // Back from Android's settings, perhaps with access granted, or from a file manager.
            crate::refresh_access();
            self.power.stale();
            self.browser.stale();
            ctx.request_repaint();
        }
        let Some(v) = &mut self.view else { return };
        // On coming back, and now and then while frames are drawn anyway (an idle view draws none).
        if regained || now - self.disk_checked > 2.0 {
            self.disk_checked = now;
            if !v.doc.conflict && !v.doc.disk_unchanged() {
                v.doc.conflict = true;
                ctx.request_repaint();
            }
        }
        if let Some(wait) = v.doc.autosave_wait(now) {
            let busy = down || v.holding;
            if lost || (wait <= 0.0 && !busy) {
                // A press that moved nothing, or an edit undone: no write.
                if !v.doc.changed() {
                    v.doc.dirty = false;
                } else {
                    match v.doc.save() {
                        Ok(()) => self.status = Some("autosaved".into()),
                        Err(e) => {
                            self.status = Some(e);
                            // Tried again after the same wait, not every frame.
                            v.doc.touch();
                        }
                    }
                }
                ctx.request_repaint();
            } else if !busy {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait.max(0.0)));
            }
        }
        if let Some(rs) = rs {
            v.write_thumbnail(rs);
        }
        if v.doc.path != self.remembered && v.doc.path.exists() {
            let note = last_note();
            if let Some(dir) = note.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if std::fs::write(note, v.doc.path.to_string_lossy().as_bytes()).is_ok() {
                self.remembered = v.doc.path.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::AUTOSAVE_S;

    /// An empty folder of its own for a test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("geode-mobile-files-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn edit(doc: &mut Doc) {
        doc.checkpoint();
        doc.file.layers[0].position[0] += 1.0;
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_file_changed_on_disk_is_not_written_over() {
        let dir = folder("conflict");
        let path = dir.join("a.sdf");
        let theirs = new_scene().unwrap().to_json().replace("Layer 1", "Theirs");
        std::fs::write(&path, new_scene().unwrap().to_json()).unwrap();
        let mut doc = Doc::open(&path).unwrap();
        edit(&mut doc);
        std::fs::write(&path, &theirs).unwrap();
        assert!(!doc.disk_unchanged());
        assert!(doc.save().is_err() && doc.conflict && doc.dirty);
        assert_eq!(text(&path), theirs);
        assert_eq!(doc.autosave_wait(100.0), None, "no autosave while in conflict");
        // Mine as a copy: theirs stays, the document moves to the copy.
        let mine = doc.file.clone();
        assert!(doc.save_as(path.clone()).is_err(), "save as never overwrites");
        doc.save_as(dir.join("b.sdf")).unwrap();
        assert_eq!(text(&path), theirs);
        assert_eq!(SdfFile::load(&dir.join("b.sdf")).unwrap(), mine);
        assert!(!doc.conflict && doc.name == "b");
        // Loading the disk version can be undone.
        std::fs::write(dir.join("b.sdf"), &theirs).unwrap();
        doc.load_disk().unwrap();
        assert_eq!(doc.file.layers[0].name, "Theirs");
        assert!(doc.undo() && doc.file == mine);
        // A file removed from under the document is a change too.
        std::fs::remove_file(dir.join("b.sdf")).unwrap();
        assert!(doc.save().is_err());
        assert!(!dir.join("b.sdf").exists());
    }

    /// An example (no file yet) never writes over a file that has appeared at its path since.
    #[test]
    fn a_new_document_does_not_take_an_existing_file() {
        let dir = folder("new");
        let path = dir.join("a.sdf");
        let mut doc = Doc::new("a", new_scene().unwrap(), path.clone());
        std::fs::write(&path, "someone else's").unwrap();
        edit(&mut doc);
        assert!(doc.save().is_err());
        assert_eq!(text(&path), "someone else's");
    }

    #[test]
    fn looking_does_not_rewrite() {
        let dir = folder("look");
        let path = dir.join("a.sdf");
        // Written another way than `to_json` writes it.
        let original = serde_json::to_string(&new_scene().unwrap()).unwrap();
        std::fs::write(&path, &original).unwrap();
        let mut doc = Doc::open(&path).unwrap();
        assert_eq!(doc.autosave_wait(0.0), None);
        doc.save().unwrap();
        // A press that moves nothing, and an edit undone.
        doc.checkpoint();
        assert!(!doc.changed());
        doc.save().unwrap();
        edit(&mut doc);
        doc.undo();
        assert!(!doc.changed());
        doc.save().unwrap();
        assert_eq!(text(&path), original);
        edit(&mut doc);
        doc.save().unwrap();
        assert_eq!(SdfFile::load(&path).unwrap(), doc.file);
        assert!(!dir.join("a.sdf.tmp").exists());
    }

    /// Due `AUTOSAVE_S` after the last change, not the first.
    #[test]
    fn autosave_waits_for_a_pause() {
        let mut doc = Doc::new("a", new_scene().unwrap(), "a.sdf".into());
        assert_eq!(doc.autosave_wait(10.0), None);
        edit(&mut doc);
        assert_eq!(doc.autosave_wait(10.0), Some(AUTOSAVE_S));
        assert_eq!(doc.autosave_wait(11.0), Some(AUTOSAVE_S - 1.0));
        edit(&mut doc);
        assert_eq!(doc.autosave_wait(12.0), Some(AUTOSAVE_S));
        assert!(doc.autosave_wait(12.0 + AUTOSAVE_S).unwrap() <= 0.0);
    }

    #[test]
    fn last_file_and_typed_names() {
        let dir = folder("last");
        let (note, path) = (dir.join("last_file"), dir.join("a.sdf"));
        assert_eq!(last_file(&note), None);
        std::fs::write(&note, path.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(last_file(&note), None, "the file is gone");
        std::fs::write(&path, "broken").unwrap();
        assert_eq!(last_file(&note), None, "the file does not read");
        std::fs::write(&path, new_scene().unwrap().to_json()).unwrap();
        assert_eq!(last_file(&note), Some(path.clone()));
        assert_eq!(named(&dir, " a "), Ok(path.clone()));
        assert_eq!(named(&dir, "a.sdf"), Ok(path));
        for bad in ["", "  ", "../a", "a/b", "a\\b", ".hidden", "a:b", ".sdf"] {
            assert!(named(&dir, bad).is_err(), "{bad:?}");
        }
    }
}
