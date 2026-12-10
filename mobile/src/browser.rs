//! The library browser: thumbnail cards of the `.sdf` files in the library folder (and its subfolders), the bundled
//! examples, and the files still in the app's own folder. The layout and the thumbnail names (`name.sdf.png`) are the
//! desktop's (`src/library.rs`, which needs desktop-only crates, so its few rules are repeated here).

use crate::files::{clean_name, last_note};
use crate::{Spike, example_save_path, files_dir, icons, viewport};
use eframe::egui;
use eframe::egui_wgpu;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// Where a sync app is expected to keep the Google Drive library on Android.
const SHARED: Option<&str> = if cfg!(target_os = "android") { Some("/storage/emulated/0/GeodeLibrary") } else { None };

/// Deleted files go here, in the library folder (outside `SDFs`, so the desktop's drawer does not list them).
const TRASH: &str = ".trash";

/// How far down a folder is read, so a link back up cannot make a search run forever.
const MAX_DEPTH: usize = 12;

// ---- the library folder -------------------------------------------------------------------------------------------

fn setting_file() -> PathBuf {
    last_note().with_file_name("library")
}

/// The chosen folder if it can be used, else the shared library if it can, else the app's own folder. Outside its own
/// folder the app needs "All files access" (without it Android lists the folders and hides the files).
fn choose(chosen: Option<PathBuf>, shared: Option<&Path>, own: &Path, access: bool) -> PathBuf {
    let usable = |p: &Path| p.is_dir() && (access || p.starts_with(own));
    chosen.filter(|p| usable(p)).or_else(|| shared.filter(|p| usable(p)).map(Into::into)).unwrap_or_else(|| own.into())
}

pub(crate) fn library_root() -> PathBuf {
    let chosen = std::fs::read_to_string(setting_file()).ok().map(PathBuf::from);
    choose(chosen, SHARED.map(Path::new), &files_dir(), crate::all_files_access())
}

/// `None`: back to the default.
fn set_library(folder: Option<&Path>) -> Result<(), String> {
    let note = setting_file();
    let done = match folder {
        Some(f) => note.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&note, f.to_string_lossy().as_bytes())),
        None if note.exists() => std::fs::remove_file(&note),
        None => Ok(()),
    };
    done.map_err(|e| format!("cannot save the setting: {e}"))
}

/// Where a library keeps its `.sdf` files: its `SDFs` folder as the desktop lays it out, else the folder itself.
fn sdfs_in(root: &Path) -> PathBuf {
    let sub = root.join("SDFs");
    if sub.is_dir() { sub } else { root.into() }
}

/// Where exported meshes go: the library's `Export` folder; without a library, the app's own folder.
pub(crate) fn export_dir() -> PathBuf {
    let root = library_root();
    if root == files_dir() { root } else { root.join("Export") }
}

/// Where new files go.
pub(crate) fn sdf_dir() -> PathBuf {
    sdfs_in(&library_root())
}

// ---- files ----------------------------------------------------------------------------------------------------------

pub(crate) fn thumbnail_path(file: &Path) -> PathBuf {
    let mut name = file.file_name().map_or_else(Default::default, |n| n.to_os_string());
    name.push(".png");
    file.with_file_name(name)
}

fn stem(path: &Path) -> String {
    path.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn by_name(paths: &mut [PathBuf]) {
    paths.sort_by_key(|p| folder_name(p).to_lowercase());
}

/// The subfolders and `.sdf` files directly in `dir`, by name; hidden ones (`.trash`) left out.
fn list(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            folders.push(path);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sdf")) {
            files.push(path);
        }
    }
    by_name(&mut folders);
    by_name(&mut files);
    (folders, files)
}

/// Every `.sdf` in `dir` and below whose name contains `filter` (case ignored).
fn search(dir: &Path, filter: &str) -> Vec<PathBuf> {
    let filter = filter.to_lowercase();
    let (mut found, mut stack) = (Vec::new(), vec![(dir.to_path_buf(), 0)]);
    while let Some((folder, depth)) = stack.pop() {
        let (folders, files) = list(&folder);
        found.extend(files.into_iter().filter(|f| stem(f).to_lowercase().contains(&filter)));
        if depth < MAX_DEPTH {
            stack.extend(folders.into_iter().map(|f| (f, depth + 1)));
        }
    }
    by_name(&mut found);
    found
}

/// The first of `name.sdf`, `name 2.sdf` ... in `dir` that is free.
fn free(dir: &Path, name: &str) -> PathBuf {
    example_save_path(dir, name, |p| p.exists())
}

/// Copies a file and its picture to `to`, which must be free.
fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot copy to {}: {e}", to.display());
    let bytes = std::fs::read(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    let mut new = std::fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(fail)?;
    std::io::Write::write_all(&mut new, &bytes).map_err(fail)?;
    let picture = thumbnail_path(from);
    if picture.exists() {
        let _ = std::fs::copy(picture, thumbnail_path(to));
    }
    Ok(())
}

/// Moves a file and its picture; never onto an existing file.
fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    // `rename` overwrites, so asked first.
    if to.exists() {
        return Err(format!("{}.sdf already exists", stem(to)));
    }
    std::fs::rename(from, to).map_err(|e| format!("cannot move {}: {e}", from.display()))?;
    let picture = thumbnail_path(from);
    if picture.exists() {
        let _ = std::fs::rename(picture, thumbnail_path(to));
    } else {
        // A picture left by an earlier file of the new name is not this one's.
        let _ = std::fs::remove_file(thumbnail_path(to));
    }
    Ok(())
}

fn renamed(file: &Path, typed: &str) -> Result<PathBuf, String> {
    let to = file.with_file_name(format!("{}.sdf", clean_name(typed)?));
    if to != file {
        move_file(file, &to)?;
    }
    Ok(to)
}

fn duplicate(file: &Path) -> Result<PathBuf, String> {
    let dir = file.parent().ok_or("no folder")?;
    let to = free(dir, &format!("{} copy", stem(file)));
    copy_file(file, &to)?;
    Ok(to)
}

/// "Delete": into the library's `.trash`, under a free name.
fn trash(file: &Path, root: &Path) -> Result<PathBuf, String> {
    let bin = root.join(TRASH);
    std::fs::create_dir_all(&bin).map_err(|e| format!("cannot make {}: {e}", bin.display()))?;
    let to = free(&bin, &stem(file));
    move_file(file, &to)?;
    Ok(to)
}

fn new_folder(dir: &Path, typed: &str) -> Result<PathBuf, String> {
    let path = dir.join(clean_name(typed)?);
    std::fs::create_dir(&path).map_err(|e| format!("cannot make the folder: {e}"))?;
    Ok(path)
}

/// The files in `own` whose content is nowhere in `library`.
fn not_in_library(own: &Path, library: &Path) -> Vec<PathBuf> {
    let there = search(library, "");
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    list(own)
        .1
        .into_iter()
        .filter(|f| {
            let Ok(bytes) = std::fs::read(f) else { return false };
            !there.iter().any(|t| size(t) == Some(bytes.len() as u64) && std::fs::read(t).is_ok_and(|b| b == bytes))
        })
        .collect()
}

/// Copies (never moves) these into `library`; a taken name gets a number.
fn copy_into(files: &[PathBuf], library: &Path) -> Result<usize, String> {
    for f in files {
        copy_file(f, &free(library, &stem(f)))?;
    }
    Ok(files.len())
}

// ---- the view ---------------------------------------------------------------------------------------------------

/// A card's width in a browser `room` points wide: 184, or half the room on a screen too narrow for two of those.
fn card_width(room: f32, gap: f32) -> f32 {
    ((room - gap) / 2.0).floor().min(184.0)
}
/// Pictures read from disk in one frame, so opening a large folder does not stall.
const DECODES: usize = 6;
const RESCAN_S: f32 = 2.0;

/// What the name field at the top is asking for.
#[derive(Clone, PartialEq)]
enum Ask {
    Rename(PathBuf),
    NewFolder,
}

/// A folder's content as last read.
struct Content {
    at: Instant,
    root: PathBuf,
    folder: PathBuf,
    filter: String,
    folders: Vec<(PathBuf, usize)>,
    files: Vec<PathBuf>,
    /// When each file's picture was written, for those that have one (asked once a scan, not every frame).
    pictures: HashMap<PathBuf, SystemTime>,
    /// The app folder's own files, when the library is elsewhere, and those of them the library lacks.
    own: Vec<PathBuf>,
    missing: Vec<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Browser {
    pub open: bool,
    /// The folder shown; the top of the library when it is not inside it.
    folder: PathBuf,
    filter: String,
    /// The question, what is typed, and whether the field has been given the focus.
    ask: Option<(Ask, String, bool)>,
    /// The file waiting for "Delete" to be confirmed.
    delete: Option<PathBuf>,
    /// The folder looked at while a library folder is being picked.
    picking: Option<PathBuf>,
    content: Option<Content>,
    textures: HashMap<PathBuf, (SystemTime, Option<egui::TextureHandle>)>,
}

impl Browser {
    /// Read again at the next frame.
    pub fn stale(&mut self) {
        self.content = None;
    }

    fn read(&mut self) -> &Content {
        let root = library_root();
        let top = sdfs_in(&root);
        if !self.folder.starts_with(&top) || !self.folder.is_dir() {
            self.folder = top.clone();
        }
        let filter = self.filter.trim().to_string();
        let fresh = self.content.as_ref().is_some_and(|c| c.root == root && c.folder == self.folder && c.filter == filter && c.at.elapsed().as_secs_f32() < RESCAN_S);
        if !fresh {
            let (folders, files) = if filter.is_empty() {
                let (folders, files) = list(&self.folder);
                (folders.into_iter().map(|f| (search(&f, "").len(), f)).map(|(n, f)| (f, n)).collect(), files)
            } else {
                (Vec::new(), search(&self.folder, &filter))
            };
            let app = files_dir();
            let (own, missing) = if root != app && self.folder == top && filter.is_empty() { (list(&app).1, not_in_library(&app, &top)) } else { Default::default() };
            let written = |f: &PathBuf| Some((f.clone(), std::fs::metadata(thumbnail_path(f)).ok()?.modified().ok()?));
            let pictures = files.iter().chain(&own).filter_map(written).collect();
            self.content = Some(Content { at: Instant::now(), root, folder: self.folder.clone(), filter, folders, files, pictures, own, missing });
        }
        self.content.as_ref().unwrap()
    }

    /// The picture beside `file`, if there is one and it has been read.
    fn picture(&mut self, ctx: &egui::Context, file: &Path, budget: &mut usize) -> Option<egui::TextureHandle> {
        let written = *self.content.as_ref()?.pictures.get(file)?;
        let path = thumbnail_path(file);
        if let Some((at, t)) = self.textures.get(&path)
            && *at == written
        {
            return t.clone();
        }
        if *budget == 0 {
            ctx.request_repaint();
            return None;
        }
        *budget -= 1;
        let texture = image::open(&path).ok().map(|i| {
            let i = i.to_rgba8();
            let image = egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw());
            ctx.load_texture(path.to_string_lossy(), image, egui::TextureOptions::LINEAR)
        });
        self.textures.insert(path, (written, texture.clone()));
        texture
    }
}

/// A card: the picture (else an icon), the name, and a line under it.
fn card(ui: &mut egui::Ui, width: f32, picture: Option<egui::TextureHandle>, icon: &str, tint: egui::Color32, name: &str, caption: &str, selected: bool) -> egui::Response {
    // A 4:3 picture and the name under it.
    let inside = egui::vec2(width - 8.0, (width - 8.0) * 0.75);
    // Clicks only: a finger's drag scrolls the list.
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, inside.y + 36.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = if response.hovered() || response.is_pointer_button_down_on() { 52 } else { 38 };
    ui.painter().rect_filled(rect, 6.0, egui::Color32::from_gray(fill));
    if selected {
        ui.painter().rect_stroke(rect, 6.0, egui::Stroke::new(2.0, ui.visuals().selection.bg_fill), egui::StrokeKind::Inside);
    }
    let area = egui::Rect::from_min_size(rect.min + egui::vec2(4.0, 4.0), inside);
    match picture {
        Some(t) => {
            let size = t.size_vec2();
            let shown = egui::Rect::from_center_size(area.center(), size * (area.width() / size.x).min(area.height() / size.y));
            ui.painter().image(t.id(), shown, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        }
        None => icons::image(icon, 52.0, tint).paint_at(ui, egui::Rect::from_center_size(area.center(), egui::vec2(52.0, 52.0))),
    }
    let text = |ui: &egui::Ui, s: &str, y: f32, size: f32, gray: u8| {
        let mut job = egui::text::LayoutJob::simple_singleline(s.into(), egui::FontId::proportional(size), egui::Color32::from_gray(gray));
        job.wrap = egui::text::TextWrapping::truncate_at_width(inside.x - 4.0);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(rect.left_top() + egui::vec2(6.0, inside.y + y), galley, egui::Color32::from_gray(gray));
    };
    if caption.is_empty() {
        text(ui, name, 10.0, 15.0, 220);
    } else {
        text(ui, name, 5.0, 14.0, 220);
        text(ui, caption, 22.0, 11.0, 140);
    }
    response
}

enum Do {
    Open(PathBuf),
    Example(usize),
    Enter(PathBuf),
    Ask(Ask, String),
    Duplicate(PathBuf),
    Delete(PathBuf),
    Copy(Vec<PathBuf>),
    Library(Option<PathBuf>),
}

/// A file's card with its menu: a long press on the card, or the button in its corner.
fn file_card(ui: &mut egui::Ui, width: f32, b: &mut Browser, file: &Path, caption: &str, open: Option<&Path>, budget: &mut usize, act: &mut Option<Do>) {
    let name = stem(file);
    let picture = b.picture(ui.ctx(), file, budget);
    let response = card(ui, width, picture, "shape_cube", egui::Color32::from_gray(110), &name, caption, open == Some(file));
    let corner = egui::Rect::from_min_size(response.rect.right_top() + egui::vec2(-38.0, 2.0), egui::vec2(36.0, 36.0));
    // Drawn over the card without taking room in the row (`ui.put` would).
    let more = ui.interact(corner, response.id.with("more"), egui::Sense::click());
    if ui.is_rect_visible(corner) {
        ui.painter().rect_filled(corner, 6.0, egui::Color32::from_black_alpha(if more.hovered() { 170 } else { 110 }));
        icons::image("more", 20.0, egui::Color32::from_gray(220)).paint_at(ui, egui::Rect::from_center_size(corner.center(), egui::vec2(20.0, 20.0)));
    }
    more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Menu of {name}")));
    let mut menu = |ui: &mut egui::Ui| {
        ui.set_min_width(180.0);
        let item = |ui: &mut egui::Ui, icon, text| ui.add(egui::Button::image_and_text(icons::image(icon, 18.0, ui.visuals().text_color()), text).min_size(egui::vec2(180.0, crate::panels::ROW))).clicked();
        if item(ui, "open", "Open") {
            *act = Some(Do::Open(file.into()));
        }
        if item(ui, "rename", "Rename") {
            *act = Some(Do::Ask(Ask::Rename(file.into()), name.clone()));
        }
        if item(ui, "duplicate", "Duplicate") {
            *act = Some(Do::Duplicate(file.into()));
        }
        if item(ui, "delete", "Delete") {
            *act = Some(Do::Delete(file.into()));
        }
    };
    egui::Popup::context_menu(&response).show(&mut menu);
    egui::Popup::menu(&more).show(&mut menu);
    if response.clicked() {
        *act = Some(Do::Open(file.into()));
    }
}

fn wide_button(ui: &mut egui::Ui, icon: &str, text: &str) -> egui::Response {
    let image = icons::image(icon, 18.0, ui.visuals().text_color());
    ui.add(egui::Button::image_and_text(image, text).min_size(egui::vec2(0.0, crate::panels::ROW)))
}

fn access_button(ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        if wide_button(ui, "settings", "Allow access to all files").clicked() {
            crate::open_all_files_settings();
        }
        ui.label("needed to use the GeodeLibrary folder on this device. Opens Android's settings; switch it on there and come back.");
    });
}

// ---- picking a library folder -------------------------------------------------------------------------------------

/// How far up the picker goes: the device's shared storage, or without access to it the app's own folder.
// shortcut: an SD card (/storage/XXXX-XXXX) cannot be reached, add it as a second top when someone needs it.
fn picker_top(access: bool, own: &Path) -> PathBuf {
    SHARED.and_then(|s| Path::new(s).parent()).filter(|_| access).unwrap_or(own).into()
}

enum Picked {
    Nothing,
    Cancel,
    /// The folder shown is the one wanted.
    Folder,
}

/// The folders in `dir`: a tap goes in, "Up" goes out, no further than `top`.
fn folder_picker(ui: &mut egui::Ui, dir: &mut PathBuf, top: &Path, access: bool) -> Picked {
    if !dir.starts_with(top) || !dir.is_dir() {
        *dir = top.into();
    }
    let mut picked = Picked::Nothing;
    let mut go = None;
    ui.horizontal_wrapped(|ui| {
        if wide_button(ui, "close", "Cancel").clicked() {
            picked = Picked::Cancel;
        }
        if dir != top && wide_button(ui, "up", "Up").clicked() {
            go = dir.parent().map(PathBuf::from);
        }
        if wide_button(ui, "save", "Use this folder").clicked() {
            picked = Picked::Folder;
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Library folder:");
        ui.add(egui::Label::new(egui::RichText::new(dir.display().to_string()).monospace().strong()).wrap());
    });
    if !access {
        access_button(ui);
    }
    ui.separator();
    egui::ScrollArea::vertical().id_salt("folder picker").auto_shrink([false, false]).show(ui, |ui| {
        let width = card_width(ui.available_width(), ui.spacing().item_spacing.x);
        let folders = list(dir).0;
        ui.horizontal_wrapped(|ui| {
            for path in &folders {
                if card(ui, width, None, "open", egui::Color32::from_rgb(210, 170, 80), &folder_name(path), "", false).clicked() {
                    go = Some(path.clone());
                }
            }
        });
        if folders.is_empty() {
            ui.weak("No folders in here.");
        }
    });
    if let Some(to) = go {
        *dir = to;
    }
    picked
}

impl Spike {
    pub(crate) fn toggle_browser(&mut self) {
        // What is open is saved first, so its card and picture are up to date.
        if !self.browser.open {
            self.flush();
        }
        self.browser.open = !self.browser.open;
        self.browser.ask = None;
        self.browser.delete = None;
        self.browser.picking = None;
        self.browser.stale();
    }

    /// The browser, in place of the view and its panels.
    pub(crate) fn browser_ui(&mut self, ui: &mut egui::Ui, rs: &egui_wgpu::RenderState) {
        egui_extras::install_image_loaders(ui.ctx());
        let open = self.view.as_ref().map(|v| v.doc.path.clone());
        let mut b = std::mem::take(&mut self.browser);
        let c = b.read();
        let (root, folder, folders, files, own, missing) = (c.root.clone(), c.folder.clone(), c.folders.clone(), c.files.clone(), c.own.clone(), c.missing.clone());
        let top = sdfs_in(&root);
        let app = files_dir();
        let access = crate::all_files_access();
        if let Some(mut dir) = b.picking.take() {
            match folder_picker(ui, &mut dir, &picker_top(access, &app), access) {
                Picked::Nothing => b.picking = Some(dir),
                Picked::Cancel => {}
                Picked::Folder => {
                    self.status = set_library(Some(&dir)).err();
                    b.stale();
                }
            }
            self.browser = b;
            return;
        }
        let searching = !b.filter.trim().is_empty();
        let mut act = None;
        let (mut close, mut new_file, mut answer) = (false, false, false);
        ui.horizontal_wrapped(|ui| {
            close = wide_button(ui, "close", "Close").clicked();
            if folder != top && wide_button(ui, "up", "Up").clicked() {
                act = folder.parent().map(|p| Do::Enter(p.into()));
            }
            ui.add_sized([220.0, crate::panels::ROW], egui::TextEdit::singleline(&mut b.filter).hint_text("Search").align(egui::Align2::LEFT_CENTER));
            if searching && wide_button(ui, "close", "Clear").clicked() {
                b.filter.clear();
            }
            new_file = wide_button(ui, "new", "New file").clicked();
            if wide_button(ui, "open", "New folder").clicked() {
                act = Some(Do::Ask(Ask::NewFolder, String::new()));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Folder:");
            ui.add(egui::Label::new(egui::RichText::new(folder.display().to_string()).monospace().strong()).wrap());
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(if root == app { "Library (this app's own folder):" } else { "Library:" });
            ui.monospace(root.display().to_string());
            if let Some(shared) = SHARED.map(Path::new)
                && root != shared
                && access
                && shared.is_dir()
                && wide_button(ui, "library", "Use GeodeLibrary").clicked()
            {
                act = Some(Do::Library(None));
            }
            if root != app && wide_button(ui, "library", "Use the app's folder").clicked() {
                act = Some(Do::Library(Some(app.clone())));
            }
            if wide_button(ui, "open", "Other folder").clicked() {
                b.picking = Some(root.clone());
            }
        });
        if !access {
            access_button(ui);
        } else if let Some(shared) = SHARED
            && !Path::new(shared).is_dir()
        {
            ui.label(format!("No {shared} yet: let a sync app mirror your Google Drive GeodeLibrary there."));
        }
        if let Some((ask, text, focused)) = &mut b.ask {
            let mut cancel = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(match ask {
                    Ask::Rename(f) => format!("Rename {} to", stem(f)),
                    Ask::NewFolder => "New folder".into(),
                });
                let width = 320f32.min(ui.available_width() - 8.0);
                let field = ui.add_sized([width, crate::panels::ROW], egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER));
                if !*focused {
                    field.request_focus();
                    *focused = true;
                }
                answer = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                answer |= wide_button(ui, "save", "OK").clicked();
                cancel = wide_button(ui, "close", "Cancel").clicked();
            });
            if cancel {
                b.ask = None;
            }
        }
        ui.separator();
        let mut budget = DECODES;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let width = card_width(ui.available_width(), ui.spacing().item_spacing.x);
            ui.horizontal_wrapped(|ui| {
                for (path, count) in &folders {
                    let items = if *count == 1 { "1 file".into() } else { format!("{count} files") };
                    if card(ui, width, None, "open", egui::Color32::from_rgb(210, 170, 80), &folder_name(path), &items, false).clicked() {
                        act = Some(Do::Enter(path.clone()));
                    }
                }
                for file in &files {
                    // In a search, the folder each was found in.
                    let caption = if searching { file.parent().and_then(|p| p.strip_prefix(&folder).ok()).map(|p| p.display().to_string()).unwrap_or_default() } else { String::new() };
                    file_card(ui, width, &mut b, file, &caption, open.as_deref(), &mut budget, &mut act);
                }
            });
            if folders.is_empty() && files.is_empty() {
                ui.weak(if searching { "Nothing matches the search." } else { "No files here yet." });
            }
            if !own.is_empty() {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.heading("In the app's own folder");
                    ui.monospace(app.display().to_string());
                    let n = missing.len();
                    let what = if n == 1 { "Copy 1 file into the library".into() } else { format!("Copy {n} files into the library") };
                    if n > 0 && wide_button(ui, "duplicate", &what).on_hover_text("The originals stay where they are").clicked() {
                        act = Some(Do::Copy(missing.clone()));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for file in &own {
                        let caption = if missing.contains(file) { "not in the library" } else { "also in the library" };
                        file_card(ui, width, &mut b, file, caption, open.as_deref(), &mut budget, &mut act);
                    }
                });
            }
            if folder == top && !searching {
                ui.separator();
                ui.heading("Examples");
                ui.horizontal_wrapped(|ui| {
                    for (i, (name, _)) in viewport::EXAMPLES.iter().enumerate() {
                        if card(ui, width, None, "template", egui::Color32::from_gray(150), name, "built in; saved as a new file", false).clicked() {
                            act = Some(Do::Example(i));
                        }
                    }
                });
            }
        });
        if let Some(file) = b.delete.clone() {
            let (mut yes, mut no) = (false, false);
            let modal = egui::Modal::new(egui::Id::unique("delete file")).show(ui.ctx(), |ui| {
                ui.set_max_width(420f32.min(ui.ctx().content_rect().width() - 48.0));
                ui.heading(format!("Delete {}?", stem(&file)));
                ui.label(format!("It is moved to the {TRASH} folder of the library, and can be fetched back from there with a file manager."));
                ui.horizontal(|ui| {
                    yes = wide_button(ui, "delete", "Delete").clicked();
                    no = wide_button(ui, "close", "Cancel").clicked();
                });
            });
            if yes {
                self.delete_file(rs, &mut b, &file);
            }
            if yes || no || modal.should_close() {
                b.delete = None;
            }
        }
        if answer && let Some((ask, text, _)) = b.ask.clone() {
            let done = match &ask {
                Ask::Rename(file) => self.rename_file(file, &text),
                Ask::NewFolder => new_folder(&folder, &text).map(|p| b.folder = p),
            };
            match done {
                Ok(()) => b.ask = None,
                Err(e) => self.status = Some(e),
            }
            b.stale();
        }
        if close {
            b.open = false;
        }
        match act {
            Some(Do::Enter(f)) => {
                b.folder = f;
                b.filter.clear();
            }
            Some(Do::Ask(ask, text)) => b.ask = Some((ask, text, false)),
            Some(Do::Duplicate(f)) => {
                // The open file's latest edits go into the copy.
                if open.as_ref() != Some(&f) || self.flush() {
                    self.status = Some(match duplicate(&f) {
                        Ok(to) => format!("made {}", to.display()),
                        Err(e) => e,
                    });
                    b.stale();
                }
            }
            Some(Do::Delete(f)) => b.delete = Some(f),
            Some(Do::Copy(files)) => {
                self.status = Some(match copy_into(&files, &top) {
                    Ok(n) => format!("copied {n} into {}", top.display()),
                    Err(e) => e,
                });
                b.stale();
            }
            Some(Do::Library(path)) => {
                self.status = set_library(path.as_deref()).err();
                b.stale();
            }
            Some(Do::Open(f)) => {
                if open.as_ref() == Some(&f) {
                    b.open = false;
                } else {
                    self.open_file(rs, &f);
                    b.open = !self.view.as_ref().is_some_and(|v| v.doc.path == f);
                }
            }
            Some(Do::Example(i)) => {
                self.open_example(rs, i);
                b.open = !self.view.as_ref().is_some_and(|v| v.doc.name == viewport::EXAMPLES[i].0);
            }
            None => {}
        }
        if new_file {
            let before = open;
            self.new_file(rs, &folder);
            b.open = self.view.as_ref().map(|v| &v.doc.path) == before.as_ref();
            b.stale();
        }
        self.browser = b;
    }

    /// Renames a file; the open one goes on being edited under its new name.
    fn rename_file(&mut self, file: &Path, typed: &str) -> Result<(), String> {
        let is_open = self.view.as_ref().is_some_and(|v| v.doc.path == file);
        if is_open && !self.flush() {
            return Err("not renamed: the open file could not be saved".into());
        }
        let to = renamed(file, typed)?;
        if is_open && let Some(v) = &mut self.view {
            v.doc.name = stem(&to);
            v.doc.path = to;
        }
        Ok(())
    }

    /// Moves a file to the trash; when it is the open one, an example takes its place.
    fn delete_file(&mut self, rs: &egui_wgpu::RenderState, b: &mut Browser, file: &Path) {
        let is_open = self.view.as_ref().is_some_and(|v| v.doc.path == file);
        if is_open && !self.flush() {
            return;
        }
        // The app folder's files go to its own trash.
        let root = library_root();
        let root = if file.starts_with(&root) { root } else { files_dir() };
        match trash(file, &root) {
            Ok(to) => {
                if is_open {
                    // Not saved again: that would bring it back, or warn that it is gone.
                    self.view = None;
                    self.open_example(rs, 1);
                }
                self.status = Some(format!("moved to {}", to.display()));
            }
            Err(e) => self.status = Some(e),
        }
        b.stale();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library of its own for a test: two files at the top, one two folders down, one in the trash.
    fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("geode-mobile-browser-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["SDFs/TopoTests/Deep", "SDFs/Empty", ".trash"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in ["SDFs/b.sdf", "SDFs/A.sdf", "SDFs/TopoTests/Deep/Inner.sdf", ".trash/gone.sdf", "SDFs/notes.txt"] {
            std::fs::write(root.join(file), file).unwrap();
        }
        std::fs::write(root.join("SDFs/b.sdf.png"), "picture").unwrap();
        root
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| folder_name(p)).collect()
    }

    #[test]
    fn listing_and_search() {
        let root = tree("list");
        let sdfs = sdfs_in(&root);
        assert_eq!(sdfs, root.join("SDFs"));
        assert_eq!(sdfs_in(&sdfs), sdfs, "no SDFs folder: the folder itself");
        let (folders, files) = list(&sdfs);
        assert_eq!(names(&folders), ["Empty", "TopoTests"]);
        assert_eq!(names(&files), ["A.sdf", "b.sdf"]);
        assert!(list(&root).0.iter().all(|f| !f.ends_with(TRASH)), "the trash is hidden");
        assert_eq!(names(&search(&sdfs, "INN")), ["Inner.sdf"]);
        assert_eq!(names(&search(&root, "")), ["A.sdf", "b.sdf", "Inner.sdf"]);
    }

    #[test]
    fn thumbnails_are_named_as_the_desktop_names_them() {
        assert_eq!(thumbnail_path(Path::new("lib/SDFs/arrow.sdf")), PathBuf::from("lib/SDFs/arrow.sdf.png"));
    }

    #[test]
    fn rename_takes_the_picture_and_never_overwrites() {
        let sdfs = tree("rename").join("SDFs");
        let b = sdfs.join("b.sdf");
        assert!(renamed(&b, "A").is_err(), "taken");
        assert!(renamed(&b, "../x").is_err());
        assert_eq!(renamed(&b, "b"), Ok(b.clone()), "the same name is no change");
        let c = renamed(&b, "c").unwrap();
        assert!(!b.exists() && !thumbnail_path(&b).exists());
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "SDFs/b.sdf");
        assert_eq!(std::fs::read_to_string(thumbnail_path(&c)).unwrap(), "picture");
        assert_eq!(std::fs::read_to_string(sdfs.join("A.sdf")).unwrap(), "SDFs/A.sdf");
    }

    #[test]
    fn duplicate_and_new_folder() {
        let sdfs = tree("duplicate").join("SDFs");
        let one = duplicate(&sdfs.join("b.sdf")).unwrap();
        let two = duplicate(&sdfs.join("b.sdf")).unwrap();
        assert_eq!(names(&[one.clone(), two]), ["b copy.sdf", "b copy 2.sdf"]);
        assert!(thumbnail_path(&one).exists());
        assert!(new_folder(&sdfs, "New one").unwrap().is_dir());
        assert!(new_folder(&sdfs, "New one").is_err());
        assert!(new_folder(&sdfs, ".trash").is_err());
    }

    #[test]
    fn delete_moves_to_the_trash_and_keeps_what_is_there() {
        let root = tree("delete");
        let b = root.join("SDFs/b.sdf");
        let first = trash(&b, &root).unwrap();
        assert_eq!(first, root.join(".trash/b.sdf"));
        assert!(!b.exists() && thumbnail_path(&first).exists());
        std::fs::write(&b, "another").unwrap();
        let second = trash(&b, &root).unwrap();
        assert_eq!(second, root.join(".trash/b 2.sdf"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "SDFs/b.sdf");
    }

    #[test]
    fn copying_the_app_folders_files_never_overwrites_or_removes() {
        let root = tree("copy");
        let (own, sdfs) = (root.join("own"), root.join("SDFs"));
        std::fs::create_dir_all(&own).unwrap();
        // The same as one deep in the library, a different one under a taken name, and a new one.
        std::fs::write(own.join("same.sdf"), "SDFs/TopoTests/Deep/Inner.sdf").unwrap();
        std::fs::write(own.join("b.sdf"), "mine").unwrap();
        std::fs::write(own.join("new.sdf"), "new").unwrap();
        let missing = not_in_library(&own, &sdfs);
        assert_eq!(names(&missing), ["b.sdf", "new.sdf"]);
        assert_eq!(copy_into(&missing, &sdfs), Ok(2));
        assert_eq!(std::fs::read_to_string(sdfs.join("b.sdf")).unwrap(), "SDFs/b.sdf");
        assert_eq!(std::fs::read_to_string(sdfs.join("b 2.sdf")).unwrap(), "mine");
        assert_eq!(list(&own).1.len(), 3, "the originals stay");
        assert!(not_in_library(&own, &sdfs).is_empty(), "nothing is offered twice");
    }

    #[test]
    fn the_library_folder_needs_access_outside_the_apps_own() {
        let root = tree("choose");
        let (own, shared) = (root.join("SDFs"), root.join(".trash"));
        let nowhere = root.join("nowhere");
        assert_eq!(choose(None, Some(&shared), &own, true), shared);
        assert_eq!(choose(None, Some(&shared), &own, false), own);
        assert_eq!(choose(None, Some(&nowhere), &own, true), own);
        assert_eq!(choose(Some(own.join("Empty")), Some(&shared), &own, false), own.join("Empty"), "inside the app's folder needs none");
        assert_eq!(choose(Some(root.clone()), Some(&shared), &own, false), own);
        assert_eq!(choose(Some(root.clone()), None, &own, true), root);
        assert_eq!(choose(Some(nowhere), Some(&shared), &own, true), shared, "a chosen folder that is gone");
    }

    #[test]
    fn the_folder_picker_stays_under_its_top() {
        let root = tree("picker");
        let top = root.join("SDFs");
        assert_eq!(picker_top(false, &top), top);
        let ctx = egui::Context::default();
        for (start, shown) in [(top.join("TopoTests"), top.join("TopoTests")), (root.clone(), top.clone()), (top.join("gone"), top.clone())] {
            let mut dir = start;
            ctx.run_ui(Default::default(), |ui| {
                folder_picker(ui, &mut dir, &top, true);
            })
            .textures_delta
            .clear();
            assert_eq!(dir, shown);
        }
    }

    /// Renaming the open file keeps editing it; deleting it opens something else and does not bring it back.
    #[test]
    fn the_open_file_can_be_renamed_and_deleted() {
        let rs = crate::test_render_state();
        let dir = std::env::temp_dir().join(format!("geode_open_ops_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::test_files_dir();
        let a = dir.join("OpenA.sdf");
        std::fs::write(&a, viewport::EXAMPLES[1].1).unwrap();
        let mut app = Spike::empty();
        app.open_file(&rs, &a);
        let edit = |app: &mut Spike| {
            let v = app.view.as_mut().unwrap();
            v.doc.checkpoint();
            v.doc.file.layers[0].position[0] += 1.0;
        };
        edit(&mut app);
        app.rename_file(&a, "OpenB").unwrap();
        let b = dir.join("OpenB.sdf");
        let v = app.view.as_ref().unwrap();
        assert!(v.doc.path == b && v.doc.name == "OpenB" && !a.exists());
        assert_eq!(crate::sdf_file::SdfFile::load(&b).unwrap(), v.doc.file, "the edit went with it");
        edit(&mut app);
        assert!(app.flush(), "no conflict after a rename");
        // The write left a picture beside it.
        app.view.as_mut().unwrap().finish_meshing(&rs);
        app.view.as_mut().unwrap().write_thumbnail(&rs);
        let picture = image::open(thumbnail_path(&b)).unwrap();
        assert_eq!((picture.width(), picture.height()), (320, 240));
        edit(&mut app);
        let mut browser = Browser::default();
        app.delete_file(&rs, &mut browser, &b);
        assert!(!b.exists());
        assert!(app.view.as_ref().unwrap().doc.path != b);
        assert!(app.flush() && !b.exists());
    }

    /// A finger swipe over the cards scrolls the list and opens nothing; a tap opens the card under it.
    #[test]
    fn a_finger_swipe_over_the_cards_scrolls_and_opens_nothing() {
        let rs = crate::test_render_state();
        crate::test_files_dir();
        let folder = files_dir().join(format!("cards-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..40 {
            std::fs::write(folder.join(format!("card{i:02}.sdf")), viewport::EXAMPLES[1].1).unwrap();
        }
        let mut app = Spike::empty();
        app.open_example(&rs, 1);
        app.browser.open = true;
        app.browser.folder = folder.clone();
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |app: &mut Spike, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))), time: Some(time), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone()))).textures_delta.clear();
        };
        let mut drag = |app: &mut Spike, from: egui::Pos2, by: egui::Vec2| {
            let touch = |phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(1), phase, pos, force: None };
            let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(app, vec![touch(egui::TouchPhase::Start, from), egui::Event::PointerMoved(from), button(from, true)]);
            for i in 1..=8 {
                let at = from + by * (i as f32 / 8.0);
                frame(app, vec![touch(egui::TouchPhase::Move, at), egui::Event::PointerMoved(at)]);
            }
            frame(app, vec![touch(egui::TouchPhase::End, from + by), button(from + by, false), egui::Event::PointerGone]);
            // Past any fling.
            for _ in 0..90 {
                frame(app, Vec::new());
            }
        };
        let open = |app: &Spike| app.view.as_ref().unwrap().doc.path.clone();
        drag(&mut app, egui::pos2(500.0, 5.0), egui::Vec2::ZERO);
        let before = open(&app);
        let at = egui::pos2(100.0, 450.0);
        drag(&mut app, at, egui::vec2(0.0, -300.0));
        assert!(app.browser.open && open(&app) == before, "the swipe opened {:?}", open(&app));
        drag(&mut app, at, egui::Vec2::ZERO);
        let scrolled = open(&app);
        assert!(!app.browser.open && scrolled.starts_with(&folder), "the tap opened nothing: {scrolled:?}");
        // Swiped back to the top, the same place holds an earlier card: the first swipe did scroll.
        app.toggle_browser();
        for _ in 0..3 {
            drag(&mut app, egui::pos2(100.0, 300.0), egui::vec2(0.0, 380.0));
        }
        drag(&mut app, at, egui::Vec2::ZERO);
        assert!(open(&app) < scrolled, "{:?} then {scrolled:?}", open(&app));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
