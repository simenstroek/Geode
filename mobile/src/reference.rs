//! The reference model beside the composition (a human for scale, or a mesh from the library's `Reference` folder):
//! which one and where. App settings, kept in `reference.json` beside the note of the last file, never in the `.sdf`.
//! Placing it is the desktop's code (composer_reference.rs); drawing is the viewport's.

use crate::composer_reference::{Reference, ReferenceMesh, ReferenceSettings};
use crate::meshformats::{self, HUMAN};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The bundled human, hidden until asked for. The examples are 3 to 5.5 units tall around the origin: it stands to their
/// right, 5 tall.
fn defaults() -> ReferenceSettings {
    ReferenceSettings { path: HUMAN.into(), visible: false, opacity: 0.6, height: 5.0, offset: [3.2, -2.2, 0.0], yaw: 0.0 }
}

pub struct State {
    /// An empty path is no model.
    pub settings: ReferenceSettings,
    /// The mesh last asked for, or why it could not be read.
    loaded: Option<(PathBuf, Result<Arc<ReferenceMesh>, String>)>,
    loads: u64,
    unsaved: bool,
}

impl Default for State {
    fn default() -> State {
        State { settings: defaults(), loaded: None, loads: 0, unsaved: false }
    }
}

fn setting_file() -> PathBuf {
    crate::files::last_note().with_file_name("reference.json")
}

/// The meshes in the library's `Reference` folder, by name.
pub fn library_files() -> Vec<PathBuf> {
    let dir = crate::browser::library_root().join("Reference");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| meshformats::is_mesh_file(p)).collect();
    files.sort();
    files
}

pub fn name(path: &Path) -> String {
    if path == Path::new("") {
        "None".into()
    } else if path == Path::new(HUMAN) {
        "Human".into()
    } else {
        path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    }
}

impl State {
    /// As left last time.
    pub fn saved() -> State {
        let settings = std::fs::read_to_string(setting_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(defaults);
        State { settings, ..Default::default() }
    }

    pub fn set(&mut self, settings: ReferenceSettings) {
        self.unsaved |= settings != self.settings;
        self.settings = settings;
    }

    /// Writes the settings if they changed.
    pub fn keep(&mut self) {
        if !std::mem::take(&mut self.unsaved) {
            return;
        }
        let file = setting_file();
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string(&self.settings) {
            let _ = std::fs::write(file, json);
        }
    }

    /// The reference to draw, if one is shown and its mesh can be read. A mesh is read once, when first shown.
    // shortcut: read on the UI thread, move to a thread if someone's reference takes noticeably long.
    pub fn shown(&mut self) -> Option<Reference> {
        let path = &self.settings.path;
        if !self.settings.visible || path.as_os_str().is_empty() {
            return None;
        }
        if self.loaded.as_ref().is_none_or(|(p, _)| p != path) {
            self.loads += 1;
            self.loaded = Some((path.clone(), ReferenceMesh::load(path, self.loads).map(Arc::new)));
        }
        let mesh = self.loaded.as_ref()?.1.as_ref().ok()?.clone();
        Some(Reference { settings: self.settings.clone(), mesh })
    }

    /// How wide the loaded model is (along x) when it is `height` tall.
    pub fn width(&self, height: f64) -> f64 {
        let mesh = self.loaded.as_ref().and_then(|(_, m)| m.as_ref().ok());
        mesh.map_or(0.0, |m| height * f64::from((m.hi[0] - m.lo[0]) / (m.hi[1] - m.lo[1]).max(1e-6)))
    }

    /// Why the chosen model is not drawn.
    pub fn error(&self) -> Option<&str> {
        let (path, mesh) = self.loaded.as_ref()?;
        mesh.as_ref().err().filter(|_| *path == self.settings.path).map(String::as_str)
    }
}
