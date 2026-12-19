//! The library: a folder chosen in the preferences, with one subfolder per kind of file. Saving into it also writes a
//! small picture of the active view next to the file (`name.sdf.png`), so the files themselves stay light. The drawer
//! (Tab) lists what is there and lets it be dragged into the open tab.

use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Sdf,
    Noise,
    MeshGraph,
    Bake,
    Udim,
    /// Erosion settings saved from the Landscape tab.
    Erosion,
    Landscape,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Sdf, Kind::Noise, Kind::MeshGraph, Kind::Landscape, Kind::Bake, Kind::Udim, Kind::Erosion];
    /// The kinds the drawer lists (the others are only output folders).
    pub const SHOWN: [Kind; 4] = [Kind::Sdf, Kind::Noise, Kind::MeshGraph, Kind::Landscape];

    pub fn folder(self) -> &'static str {
        match self {
            Kind::Sdf => "SDFs",
            Kind::Noise => "Noises",
            Kind::MeshGraph => "Mesh Graphs",
            Kind::Bake => "Bakes",
            Kind::Udim => "UDIM Packs",
            Kind::Erosion => "Erosion Presets",
            Kind::Landscape => "Landscapes",
        }
    }

    pub fn extension(self) -> Option<&'static str> {
        match self {
            Kind::Sdf => Some("sdf"),
            Kind::Noise => Some("noisegraph"),
            Kind::MeshGraph => Some("meshgraph"),
            Kind::Erosion => Some("erosion"),
            Kind::Landscape => Some("landscape"),
            Kind::Bake | Kind::Udim => None,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Kind::Sdf => "shape_cube",
            Kind::Noise => "noise",
            Kind::MeshGraph => "mesh_graph",
            Kind::Bake => "bake",
            Kind::Udim => "udim",
            Kind::Erosion => "erosion",
            Kind::Landscape => "landscape",
        }
    }
}

static ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
static THUMBNAILS: Mutex<bool> = Mutex::new(true);
static REQUESTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static VIEW: Mutex<Option<egui::Rect>> = Mutex::new(None);
static CAPTURING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True while a screenshot for a thumbnail is on its way: views leave their hints, gizmos and statistics out of it.
pub fn capturing() -> bool {
    CAPTURING.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_capturing(on: bool) {
    CAPTURING.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn set_root(root: Option<PathBuf>) {
    if let Ok(mut r) = ROOT.lock() {
        *r = root;
    }
}

pub fn root() -> Option<PathBuf> {
    ROOT.lock().ok().and_then(|r| r.clone())
}

pub fn set_thumbnails(on: bool) {
    if let Ok(mut t) = THUMBNAILS.lock() {
        *t = on;
    }
}

/// The folder for a kind of file, when a library is set.
pub fn dir(kind: Kind) -> Option<PathBuf> {
    root().map(|r| r.join(kind.folder()))
}

/// Makes the library folder and its subfolders.
pub fn create_folders(root: &Path) -> std::io::Result<()> {
    for kind in Kind::ALL {
        std::fs::create_dir_all(root.join(kind.folder()))?;
    }
    Ok(())
}

/// A file dialog that opens in the library's folder for `kind`, when there is one. A dialog that already has a
/// directory of its own (a file the user is working on) is better left alone, so callers use this for fresh ones.
pub fn dialog(kind: Kind, dialog: rfd::FileDialog) -> rfd::FileDialog {
    match dir(kind) {
        Some(d) if d.is_dir() => dialog.set_directory(d),
        _ => dialog,
    }
}

/// The library folder for the kind of file `path` is: used to put a save dialog where the file already lives.
pub fn is_inside(path: &Path) -> bool {
    let Some(root) = root() else { return false };
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    // The file may not exist yet, but its folder does.
    let path = match (path.parent().and_then(|p| std::fs::canonicalize(p).ok()), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    };
    path.starts_with(root)
}

pub fn thumbnail_path(file: &Path) -> PathBuf {
    let mut name = file.file_name().map_or_else(Default::default, |n| n.to_os_string());
    name.push(".png");
    file.with_file_name(name)
}

/// Asks for a picture of the active view to be written next to `file`, if it was saved into the library.
pub fn request_thumbnail(file: &Path) {
    let enabled = THUMBNAILS.lock().map(|t| *t).unwrap_or(false);
    if enabled && is_inside(file) && let Ok(mut r) = REQUESTS.lock() {
        r.push(file.to_path_buf());
    }
}

pub fn take_requests() -> Vec<PathBuf> {
    REQUESTS.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default()
}

/// The screen rectangle of the view the picture is cut from; every tab sets it while it is showing.
pub fn set_view_rect(rect: egui::Rect) {
    if let Ok(mut v) = VIEW.lock() {
        *v = Some(rect);
    }
}

pub fn view_rect() -> Option<egui::Rect> {
    VIEW.lock().ok().and_then(|v| *v)
}

/// The longest side of a thumbnail, in pixels.
const THUMBNAIL_SIDE: u32 = 320;

/// Cuts `rect` (in points) out of a screenshot, scales it down and writes it as a PNG.
pub fn save_thumbnail(screenshot: &egui::ColorImage, rect: egui::Rect, pixels_per_point: f32, dest: &Path) -> Result<(), String> {
    let [width, height] = screenshot.size;
    let x0 = ((rect.min.x * pixels_per_point).round().max(0.0) as usize).min(width);
    let y0 = ((rect.min.y * pixels_per_point).round().max(0.0) as usize).min(height);
    let x1 = ((rect.max.x * pixels_per_point).round().max(0.0) as usize).min(width);
    let y1 = ((rect.max.y * pixels_per_point).round().max(0.0) as usize).min(height);
    if x1 <= x0 || y1 <= y0 {
        return Err("the view is not on screen".into());
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in y0..y1 {
        for pixel in &screenshot.pixels[y * width + x0..y * width + x1] {
            rgba.extend_from_slice(&[pixel.r(), pixel.g(), pixel.b(), 255]);
        }
    }
    let image = image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("bad image size")?;
    let longest = w.max(h) as f32;
    let image = if longest > THUMBNAIL_SIDE as f32 {
        let scale = THUMBNAIL_SIDE as f32 / longest;
        image::imageops::resize(&image, ((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1), image::imageops::FilterType::Triangle)
    } else {
        image
    };
    image.save(dest).map_err(|e| e.to_string())
}

// ---- the drawer ---------------------------------------------------------------------------------------------------

/// What a card carries while it is dragged.
#[derive(Clone, Debug)]
pub struct LibraryItem {
    pub path: PathBuf,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    name: String,
    /// The folder the file is in, relative to the kind's folder, with `/` between the names ("" for the folder itself).
    folder: String,
    /// The picture beside the file and when it was written (read once per scan, not every frame).
    thumbnail: Option<(PathBuf, Option<SystemTime>)>,
}

/// Everything under a kind's folder: the files, and every subfolder (empty ones too), as relative `/` paths.
#[derive(Clone, Debug, Default)]
struct Listing {
    entries: Vec<Entry>,
    folders: Vec<String>,
}

/// A subfolder card: its name, its relative path, and how many files it holds (in it and below it).
#[derive(Clone, Debug, PartialEq, Eq)]
struct FolderCard {
    name: String,
    path: String,
    count: usize,
}

/// How far down a library folder is read, so a link back up cannot make the scan run forever.
const MAX_DEPTH: usize = 12;

/// What the drawer asks the app to do.
pub enum Action {
    /// A card was double-clicked.
    Open(PathBuf, Kind),
    /// The "Set a library folder" button.
    ChooseFolder,
    /// One of the open tab's own entries of a card's right-click menu (`show`'s `uses`), by its index.
    Use(PathBuf, Kind, usize),
}

/// What a card's right-click menu picked that the drawer does itself.
enum Pick {
    Open,
    Use(usize),
    Rename,
    Duplicate,
    Reveal,
    Delete,
}

/// Characters a file name cannot have on Windows.
const NOT_IN_NAMES: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

/// Where `path` goes when its name (without the extension) becomes `name`: same folder, same extension.
fn renamed_path(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("The name is empty.".into());
    }
    if let Some(c) = name.chars().find(|c| NOT_IN_NAMES.contains(c)) {
        return Err(format!("A name cannot have {c} in it."));
    }
    let extension = path.extension().map(|e| e.to_string_lossy().into_owned());
    let file = match extension {
        Some(e) => format!("{name}.{e}"),
        None => name.to_string(),
    };
    let to = path.with_file_name(file);
    if to != path && to.exists() {
        return Err(format!("There is already a file named {name}."));
    }
    Ok(to)
}

/// Renames a library file and the picture beside it. The new path.
fn rename_entry(path: &Path, name: &str) -> Result<PathBuf, String> {
    let to = renamed_path(path, name)?;
    if to == path {
        return Ok(to);
    }
    std::fs::rename(path, &to).map_err(|e| format!("Could not rename {}: {e}", path.display()))?;
    let picture = thumbnail_path(path);
    if picture.is_file() {
        let _ = std::fs::rename(&picture, thumbnail_path(&to));
    }
    Ok(to)
}

/// Copies a library file and its picture to "name copy" (then "name copy 2", ...) beside it. The copy's path.
fn duplicate_entry(path: &Path) -> Result<PathBuf, String> {
    let stem = path.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let to = (1..1000)
        .map(|n| if n == 1 { format!("{stem} copy") } else { format!("{stem} copy {n}") })
        .find_map(|name| renamed_path(path, &name).ok())
        .ok_or_else(|| format!("No free name for a copy of {stem}."))?;
    std::fs::copy(path, &to).map_err(|e| format!("Could not copy {}: {e}", path.display()))?;
    let picture = thumbnail_path(path);
    if picture.is_file() {
        let _ = std::fs::copy(&picture, thumbnail_path(&to));
    }
    Ok(to)
}

/// Moves a library file and its picture to the Recycle Bin.
fn delete_entry(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| format!("Could not move {} to the Recycle Bin: {e}", path.display()))?;
    let picture = thumbnail_path(path);
    if picture.is_file() {
        let _ = trash::delete(&picture);
    }
    Ok(())
}

/// The size of a card in the drawer.
const CARD: egui::Vec2 = egui::vec2(124.0, 124.0);

const RESCAN: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Drawer {
    pub open: bool,
    tab: Option<Kind>,
    filter: String,
    listings: HashMap<Kind, (Instant, std::sync::Arc<Listing>)>,
    /// The folder open in each kind, relative to the kind's folder; kept while the app runs.
    folders: HashMap<Kind, String>,
    /// Rescans running on a worker thread: the old listing shows until the new one arrives.
    scanning: HashMap<Kind, std::sync::mpsc::Receiver<Listing>>,
    textures: HashMap<PathBuf, (Option<SystemTime>, Option<egui::TextureHandle>)>,
    /// Pictures being decoded on a worker thread, and the date of the file being decoded.
    decoding: HashMap<PathBuf, (Option<SystemTime>, std::sync::mpsc::Receiver<Option<egui::ColorImage>>)>,
    /// The file being renamed, the name typed so far and why the last try failed.
    renaming: Option<(PathBuf, String, Option<String>)>,
    /// The file waiting for "Delete" to be confirmed.
    deleting: Option<PathBuf>,
    /// What the last rename, copy or delete did, or why it failed (true: failed).
    message: Option<(String, bool)>,
}

fn scan(kind: Kind) -> Listing {
    let (Some(dir), Some(extension)) = (dir(kind), kind.extension()) else { return Listing::default() };
    scan_folder(&dir, extension)
}

/// Reads `root` and everything below it for files ending in `extension`.
fn scan_folder(root: &Path, extension: &str) -> Listing {
    let mut listing = Listing::default();
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((folder, relative, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&folder) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    let child = join_folder(&relative, &file_name);
                    listing.folders.push(child.clone());
                    stack.push((path, child, depth + 1));
                }
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
                let picture = thumbnail_path(&path);
                let thumbnail = std::fs::metadata(&picture).ok().filter(|m| m.is_file()).map(|m| (picture, m.modified().ok()));
                let name = path.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                listing.entries.push(Entry { path, name, folder: relative.clone(), thumbnail });
            }
        }
    }
    listing.entries.sort_by_key(|e| (e.name.to_lowercase(), e.folder.to_lowercase()));
    listing.folders.sort_by_key(|f| f.to_lowercase());
    listing
}

fn join_folder(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") }
}

/// True when `folder` is `current` or somewhere below it ("" is the top, which holds everything).
fn is_within(folder: &str, current: &str) -> bool {
    current.is_empty() || folder == current || folder.strip_prefix(current).is_some_and(|rest| rest.starts_with('/'))
}

/// The folder one level up from `current` ("" when `current` is already the top).
fn parent_folder(current: &str) -> &str {
    current.rfind('/').map_or("", |i| &current[..i])
}

/// The clickable steps of the path to `current`: (label, relative path), starting with the kind's own folder.
fn breadcrumb(root_label: &str, current: &str) -> Vec<(String, String)> {
    let mut steps = vec![(root_label.to_string(), String::new())];
    let mut path = String::new();
    for part in current.split('/').filter(|p| !p.is_empty()) {
        path = join_folder(&path, part);
        steps.push((part.to_string(), path.clone()));
    }
    steps
}

/// The folders directly inside `current`, with how many files each holds.
fn subfolders(listing: &Listing, current: &str) -> Vec<FolderCard> {
    listing
        .folders
        .iter()
        .filter(|f| parent_folder(f) == current)
        .map(|f| FolderCard {
            name: f.rsplit('/').next().unwrap_or(f).to_string(),
            path: f.clone(),
            count: listing.entries.iter().filter(|e| is_within(&e.folder, f)).count(),
        })
        .collect()
}

/// The files to show for `current`: without a search, the ones directly in it; with one, every file in it and below
/// it whose name contains `filter` (case ignored), flat.
fn visible_files<'a>(listing: &'a Listing, current: &str, filter: &str) -> Vec<&'a Entry> {
    let filter = filter.to_lowercase();
    listing
        .entries
        .iter()
        .filter(|e| if filter.is_empty() { e.folder == current } else { is_within(&e.folder, current) && e.name.to_lowercase().contains(&filter) })
        .collect()
}

fn decode(path: &Path) -> Option<egui::ColorImage> {
    let image = image::open(path).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}

impl Drawer {
    pub fn tab(&self) -> Kind {
        self.tab.unwrap_or(Kind::Sdf)
    }

    pub fn set_tab(&mut self, kind: Kind) {
        self.tab = Some(kind);
    }

    /// The files and folders of `kind`. The first listing is read at once; later rescans run on a worker thread.
    fn entries(&mut self, ctx: &egui::Context, kind: Kind) -> std::sync::Arc<Listing> {
        if let Some(rx) = self.scanning.get(&kind) {
            match rx.try_recv() {
                Ok(found) => {
                    self.listings.insert(kind, (Instant::now(), std::sync::Arc::new(found)));
                    self.scanning.remove(&kind);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => _ = self.scanning.remove(&kind),
            }
        }
        match self.listings.get(&kind) {
            None => {
                self.listings.insert(kind, (Instant::now(), std::sync::Arc::new(scan(kind))));
            }
            Some((at, _)) if at.elapsed() > RESCAN && !self.scanning.contains_key(&kind) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(scan(kind));
                    ctx.request_repaint();
                });
                self.scanning.insert(kind, rx);
            }
            Some(_) => {}
        }
        self.listings[&kind].1.clone()
    }

    /// The picture at `path` as written at `modified`, decoded on a worker thread the first time it is asked for.
    fn texture(&mut self, ctx: &egui::Context, path: &Path, modified: Option<SystemTime>) -> Option<egui::TextureId> {
        if let Some((m, texture)) = self.textures.get(path)
            && *m == modified
        {
            return texture.as_ref().map(|t| t.id());
        }
        match self.decoding.get(path) {
            Some((m, rx)) if *m == modified => match rx.try_recv() {
                Ok(image) => {
                    let texture = image.map(|image| ctx.load_texture(path.to_string_lossy(), image, egui::TextureOptions::LINEAR));
                    self.decoding.remove(path);
                    self.textures.insert(path.to_path_buf(), (modified, texture));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => _ = self.decoding.remove(path),
            },
            _ => {
                let (tx, rx) = std::sync::mpsc::channel();
                let (file, ctx) = (path.to_path_buf(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(decode(&file));
                    ctx.request_repaint();
                });
                self.decoding.insert(path.to_path_buf(), (modified, rx));
            }
        }
        // An older picture keeps showing while its replacement decodes.
        self.textures.get(path).and_then(|(_, t)| t.as_ref()).map(|t| t.id())
    }

    /// The drawer as a panel along the bottom. `hint` says what a drag does in the tab that is open; `uses` are the open
    /// tab's own entries of a card's right-click menu (say "Import as Quad Mesh"), picked as `Action::Use`.
    pub fn show(&mut self, ui: &mut egui::Ui, hint: &str, uses: &[&str]) -> Option<Action> {
        let mut action = None;
        let ctx = ui.ctx().clone();
        let tab = *self.tab.get_or_insert(Kind::Sdf);
        egui::Panel::bottom("library drawer").resizable(true).default_size(178.0).size_range(120.0..=560.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                for kind in Kind::SHOWN {
                    let on = tab == kind;
                    if crate::icons::button(ui, kind.icon(), kind.folder(), Some(on), true).on_hover_text(format!("Show the {} in the library", kind.folder())).clicked() {
                        self.tab = Some(kind);
                    }
                }
                ui.separator();
                let current = self.folders.get(&tab).cloned().unwrap_or_default();
                if !current.is_empty() {
                    if ui.small_button("\u{2039}").on_hover_text("Up one folder").clicked() {
                        self.folders.insert(tab, parent_folder(&current).to_string());
                    }
                    let steps = breadcrumb(tab.folder(), &current);
                    for (i, (label, path)) in steps.iter().enumerate() {
                        if i > 0 {
                            ui.weak("/");
                        }
                        if i + 1 == steps.len() {
                            ui.strong(label);
                        } else if ui.add(egui::Button::new(label).frame(false)).clicked() {
                            self.folders.insert(tab, path.clone());
                        }
                    }
                }
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Search").desired_width(140.0));
                match &self.message {
                    Some((text, true)) => _ = ui.colored_label(crate::tone::FAILURE, text),
                    Some((text, false)) => _ = ui.weak(text),
                    None => _ = ui.weak(hint),
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if crate::icons::button(ui, "close", "Close the library", None, true).on_hover_text("Close the library (Tab)").clicked() {
                        self.open = false;
                    }
                    if let Some(dir) = dir(tab)
                        && crate::icons::button(ui, "open", "Open the library folder", None, dir.is_dir()).on_hover_text("Show this folder in the file explorer").clicked()
                    {
                        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                    }
                });
            });
            ui.separator();
            if root().is_none() {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    ui.label("No library folder is set.");
                    if ui.button("Set a library folder").clicked() {
                        action = Some(Action::ChooseFolder);
                    }
                });
                return;
            }
            let listing = self.entries(&ctx, tab);
            // A folder that is gone (or a kind never visited) shows the top.
            let mut current = self.folders.get(&tab).cloned().unwrap_or_default();
            if !current.is_empty() && !listing.folders.contains(&current) {
                current.clear();
            }
            self.folders.insert(tab, current.clone());
            let searching = !self.filter.trim().is_empty();
            let folders = if searching { Vec::new() } else { subfolders(&listing, &current) };
            let files = visible_files(&listing, &current, self.filter.trim());
            if folders.is_empty() && files.is_empty() {
                if searching {
                    ui.weak("Nothing here matches the search.");
                } else {
                    ui.weak(format!("Nothing in {} yet. Files saved into this folder show up here with a picture of the view they were saved from.", tab.folder()));
                }
                return;
            }
            let mut enter = None;
            let mut picked: Option<(PathBuf, Pick)> = None;
            crate::tone::content_frame(ui).show(ui, |ui| egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for folder in &folders {
                        let (rect, response) = ui.allocate_exact_size(CARD, egui::Sense::click());
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        ui.painter().rect_filled(rect, 4.0, if response.hovered() { egui::Color32::from_gray(48) } else { egui::Color32::from_gray(36) });
                        let side = 48.0;
                        let picture = egui::Rect::from_min_size(rect.min + egui::vec2(4.0, 4.0), egui::vec2(116.0, 90.0));
                        crate::icons::image("open", side, egui::Color32::from_rgb(210, 170, 80)).paint_at(ui, egui::Rect::from_center_size(picture.center(), egui::vec2(side, side)));
                        let name = ui.painter().layout(folder.name.clone(), egui::FontId::proportional(12.0), egui::Color32::from_gray(210), 116.0);
                        ui.painter().with_clip_rect(rect).galley(rect.left_top() + egui::vec2(6.0, 96.0), name, egui::Color32::from_gray(210));
                        let count = if folder.count == 1 { "1 item".to_string() } else { format!("{} items", folder.count) };
                        let caption = ui.painter().layout(count, egui::FontId::proportional(10.0), egui::Color32::from_gray(130), 116.0);
                        ui.painter().with_clip_rect(rect).galley(rect.left_top() + egui::vec2(6.0, 110.0), caption, egui::Color32::from_gray(130));
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Folder {}", folder.name)));
                        if response.on_hover_text(format!("Open the folder {}", folder.path)).clicked() {
                            enter = Some(folder.path.clone());
                        }
                    }
                    for entry in files {
                        let (rect, response) = ui.allocate_exact_size(CARD, egui::Sense::click_and_drag());
                        // Cards scrolled out of sight only take their place.
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let hovered = response.hovered();
                        ui.painter().rect_filled(rect, 4.0, if hovered { egui::Color32::from_gray(48) } else { egui::Color32::from_gray(36) });
                        let picture = egui::Rect::from_min_size(rect.min + egui::vec2(4.0, 4.0), egui::vec2(116.0, 90.0));
                        match entry.thumbnail.as_ref().and_then(|(t, modified)| self.texture(&ctx, t, *modified)) {
                            Some(texture) => {
                                let size = ctx.tex_manager().read().meta(texture).map_or(egui::vec2(1.0, 1.0), |m| egui::vec2(m.size[0] as f32, m.size[1] as f32));
                                let fit = (picture.width() / size.x).min(picture.height() / size.y);
                                let shown = egui::Rect::from_center_size(picture.center(), size * fit);
                                ui.painter().image(texture, shown, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                            }
                            None => {
                                let side = 36.0;
                                crate::icons::image(tab.icon(), side, egui::Color32::from_gray(110)).paint_at(ui, egui::Rect::from_center_size(picture.center(), egui::vec2(side, side)));
                            }
                        }
                        let name = ui.painter().layout(entry.name.clone(), egui::FontId::proportional(12.0), egui::Color32::from_gray(210), 116.0);
                        ui.painter().with_clip_rect(rect).galley(rect.left_top() + egui::vec2(6.0, if searching { 96.0 } else { 98.0 }), name, egui::Color32::from_gray(210));
                        if searching && !entry.folder.is_empty() {
                            let caption = ui.painter().layout(entry.folder.clone(), egui::FontId::proportional(10.0), egui::Color32::from_gray(130), 116.0);
                            ui.painter().with_clip_rect(rect).galley(rect.left_top() + egui::vec2(6.0, 110.0), caption, egui::Color32::from_gray(130));
                        }
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, entry.name.clone()));
                        let response = response.on_hover_text(format!("{}\nDrag it into the view, or double-click to open it.", entry.path.display()));
                        if response.drag_started() {
                            response.dnd_set_drag_payload(LibraryItem { path: entry.path.clone(), kind: tab });
                        }
                        if response.double_clicked() {
                            action = Some(Action::Open(entry.path.clone(), tab));
                        }
                        response.context_menu(|ui| {
                            let mut pick = |ui: &mut egui::Ui, label: &str, what: Pick| {
                                if ui.button(label).clicked() {
                                    picked = Some((entry.path.clone(), what));
                                    ui.close();
                                }
                            };
                            pick(ui, "Open", Pick::Open);
                            for (i, label) in uses.iter().enumerate() {
                                pick(ui, label, Pick::Use(i));
                            }
                            ui.separator();
                            pick(ui, "Rename…", Pick::Rename);
                            pick(ui, "Duplicate", Pick::Duplicate);
                            pick(ui, "Show in Explorer", Pick::Reveal);
                            ui.separator();
                            pick(ui, "Delete…", Pick::Delete);
                        });
                    }
                });
            }));
            if let Some(path) = enter {
                self.folders.insert(tab, path);
                self.filter.clear();
            }
            if let Some((path, pick)) = picked {
                self.message = None;
                match pick {
                    Pick::Open => action = Some(Action::Open(path, tab)),
                    Pick::Use(i) => action = Some(Action::Use(path, tab, i)),
                    Pick::Rename => {
                        let name = path.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        self.renaming = Some((path, name, None));
                    }
                    Pick::Duplicate => {
                        self.message = Some(match duplicate_entry(&path) {
                            Ok(to) => (format!("Copied to {}.", to.file_stem().unwrap_or_default().to_string_lossy()), false),
                            Err(e) => (e, true),
                        });
                        self.listings.remove(&tab);
                    }
                    Pick::Reveal => _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn(),
                    Pick::Delete => self.deleting = Some(path),
                }
            }
            self.dialogs(&ctx, tab);
        });
        // A card that is being dragged follows the pointer.
        if let Some(item) = egui::DragAndDrop::payload::<LibraryItem>(&ctx)
            && let Some(pointer) = ctx.input(|i| i.pointer.interact_pos())
        {
            let name = item.path.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            egui::Area::new(egui::Id::unique("library drag")).order(egui::Order::Tooltip).fixed_pos(pointer + egui::vec2(14.0, 10.0)).interactable(false).show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(name));
            });
        }
        action
    }

    /// The rename and delete confirmations, while one is open.
    fn dialogs(&mut self, ctx: &egui::Context, tab: Kind) {
        if let Some((path, name, problem)) = self.renaming.as_mut() {
            let (mut done, mut cancel) = (false, false);
            egui::Modal::new(egui::Id::new("library rename")).show(ctx, |ui| {
                ui.heading("Rename");
                let field = ui.add(egui::TextEdit::singleline(name).desired_width(260.0));
                field.request_focus();
                if let Some(problem) = problem {
                    ui.colored_label(crate::tone::FAILURE, problem.as_str());
                }
                ui.weak("Graphs and files that use it by its path will not find it under the new name.");
                ui.horizontal(|ui| {
                    done = ui.button("Rename").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter));
                    cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
                });
            });
            if done {
                match rename_entry(path, name) {
                    Ok(_) => {
                        self.renaming = None;
                        self.listings.remove(&tab);
                    }
                    Err(e) => *problem = Some(e),
                }
            } else if cancel {
                self.renaming = None;
            }
        }
        if let Some(path) = self.deleting.clone() {
            let (mut delete, mut cancel) = (false, false);
            egui::Modal::new(egui::Id::new("library delete")).show(ctx, |ui| {
                ui.heading("Delete?");
                ui.label(format!("Move {} and its picture to the Recycle Bin?", path.file_name().unwrap_or_default().to_string_lossy()));
                ui.horizontal(|ui| {
                    delete = ui.button("Delete").clicked();
                    cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
                });
            });
            if delete {
                self.message = match delete_entry(&path) {
                    Ok(()) => Some((format!("{} is in the Recycle Bin.", path.file_stem().unwrap_or_default().to_string_lossy()), false)),
                    Err(e) => Some((e, true)),
                };
                self.deleting = None;
                self.listings.remove(&tab);
            } else if cancel {
                self.deleting = None;
            }
        }
    }

    /// The card dropped this frame, if the pointer was let go outside `keep_out` (the drawer itself).
    pub fn dropped(ctx: &egui::Context, keep_out: egui::Rect) -> Option<(LibraryItem, egui::Pos2)> {
        if !ctx.input(|i| i.pointer.any_released()) {
            return None;
        }
        let item = egui::DragAndDrop::payload::<LibraryItem>(ctx)?;
        let at = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()))?;
        if keep_out.contains(at) {
            return None;
        }
        Some(((*item).clone(), at))
    }
}

/// The library folder is global, so tests that set it take turns.
#[cfg(test)]
pub(crate) static TURN: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    use super::TURN;

    #[test]
    fn thumbnails_sit_next_to_the_file() {
        assert_eq!(thumbnail_path(Path::new("C:/lib/SDFs/arrow.sdf")), PathBuf::from("C:/lib/SDFs/arrow.sdf.png"));
    }

    #[test]
    fn a_screenshot_is_cut_down_and_written() {
        let mut screenshot = egui::ColorImage::filled([800, 600], egui::Color32::from_rgb(10, 20, 30));
        for y in 100..200 {
            for x in 100..300 {
                screenshot.pixels[y * 800 + x] = egui::Color32::from_rgb(200, 0, 0);
            }
        }
        let dir = std::env::temp_dir().join("geode_library_test");
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("view.sdf.png");
        // At 2 pixels per point the points (50,50)-(150,100) are the pixels (100,100)-(300,200): all red.
        save_thumbnail(&screenshot, egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(150.0, 100.0)), 2.0, &dest).unwrap();
        let written = image::open(&dest).unwrap().to_rgba8();
        assert_eq!((written.width(), written.height()), (200, 100));
        assert_eq!(written.get_pixel(100, 50).0, [200, 0, 0, 255]);
        // A view that is larger than the thumbnail is scaled to fit.
        save_thumbnail(&screenshot, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0)), 1.0, &dest).unwrap();
        let written = image::open(&dest).unwrap();
        assert_eq!((written.width(), written.height()), (THUMBNAIL_SIDE, 240));
        // Nothing on screen is an error, not a blank file.
        assert!(save_thumbnail(&screenshot, egui::Rect::from_min_max(egui::pos2(900.0, 0.0), egui::pos2(950.0, 50.0)), 1.0, &dest).is_err());
    }

    #[test]
    fn saving_inside_the_library_asks_for_a_thumbnail_and_outside_does_not() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("geode_library_root");
        create_folders(&root).unwrap();
        set_root(Some(root.clone()));
        set_thumbnails(true);
        take_requests();
        request_thumbnail(&root.join("SDFs").join("a.sdf"));
        request_thumbnail(&std::env::temp_dir().join("elsewhere.sdf"));
        let asked = take_requests();
        set_root(None);
        assert_eq!(asked, vec![root.join("SDFs").join("a.sdf")]);
    }

    fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("TopoTests").join("Deep")).unwrap();
        std::fs::create_dir_all(root.join("Empty")).unwrap();
        for file in ["top.sdf", "TopoTests/TopoTest01.sdf", "TopoTests/TopoTest02.sdf", "TopoTests/Deep/Inner.sdf"] {
            std::fs::write(root.join(file), "{}").unwrap();
        }
        std::fs::write(root.join("TopoTests").join("TopoTest01.sdf.png"), "").unwrap();
        root
    }

    #[test]
    fn folder_paths_go_up_and_nest() {
        assert_eq!(parent_folder("A/B/C"), "A/B");
        assert_eq!(parent_folder("A"), "");
        assert_eq!(parent_folder(""), "");
        assert!(is_within("A/B", "A"));
        assert!(is_within("A", "A"));
        assert!(is_within("anything", ""));
        assert!(!is_within("AB", "A"));
        assert_eq!(breadcrumb("SDFs", ""), vec![("SDFs".to_string(), String::new())]);
        assert_eq!(
            breadcrumb("SDFs", "TopoTests/Deep"),
            vec![("SDFs".to_string(), String::new()), ("TopoTests".to_string(), "TopoTests".to_string()), ("Deep".to_string(), "TopoTests/Deep".to_string())]
        );
    }

    #[test]
    fn the_listing_has_folders_counts_and_pictures_in_subfolders() {
        let root = tree("geode_library_tree");
        let listing = scan_folder(&root, "sdf");
        assert_eq!(listing.entries.len(), 4);
        assert_eq!(listing.folders, vec!["Empty", "TopoTests", "TopoTests/Deep"]);
        let at_top = subfolders(&listing, "");
        assert_eq!(at_top, vec![FolderCard { name: "Empty".into(), path: "Empty".into(), count: 0 }, FolderCard { name: "TopoTests".into(), path: "TopoTests".into(), count: 3 }]);
        assert_eq!(subfolders(&listing, "TopoTests"), vec![FolderCard { name: "Deep".into(), path: "TopoTests/Deep".into(), count: 1 }]);
        let top: Vec<&str> = visible_files(&listing, "", "").iter().map(|e| e.name.as_str()).collect();
        assert_eq!(top, vec!["top"]);
        let inside: Vec<&str> = visible_files(&listing, "TopoTests", "").iter().map(|e| e.name.as_str()).collect();
        assert_eq!(inside, vec!["TopoTest01", "TopoTest02"]);
        let picture = listing.entries.iter().find(|e| e.name == "TopoTest01").unwrap();
        assert_eq!(picture.path, root.join("TopoTests").join("TopoTest01.sdf"));
        assert!(picture.thumbnail.as_ref().is_some_and(|(p, _)| *p == root.join("TopoTests").join("TopoTest01.sdf.png")));
        assert!(listing.entries.iter().find(|e| e.name == "TopoTest02").unwrap().thumbnail.is_none());
    }

    #[test]
    fn search_runs_through_subfolders_and_is_flat() {
        let root = tree("geode_library_search");
        let listing = scan_folder(&root, "sdf");
        let found: Vec<(&str, &str)> = visible_files(&listing, "", "TEST").iter().map(|e| (e.name.as_str(), e.folder.as_str())).collect();
        assert_eq!(found, vec![("TopoTest01", "TopoTests"), ("TopoTest02", "TopoTests")]);
        let from_inside: Vec<&str> = visible_files(&listing, "TopoTests", "in").iter().map(|e| e.name.as_str()).collect();
        assert_eq!(from_inside, vec!["Inner"]);
        assert!(visible_files(&listing, "Empty", "top").is_empty());
    }

    #[test]
    fn the_drawer_wraps_cards_enters_folders_and_goes_back() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("geode_library_drawer_folders");
        let _ = std::fs::remove_dir_all(&root);
        create_folders(&root).unwrap();
        let sdfs = root.join("SDFs");
        std::fs::create_dir_all(sdfs.join("TopoTests")).unwrap();
        for i in 0..12 {
            std::fs::write(sdfs.join(format!("shape{i:02}.sdf")), "{}").unwrap();
        }
        std::fs::write(sdfs.join("TopoTests").join("TopoTest01.sdf"), "{}").unwrap();
        set_root(Some(root));
        let mut h = Harness::builder().with_size(egui::vec2(500.0, 400.0)).build_ui_state(
            |ui, drawer: &mut Drawer| {
                drawer.show(ui, "Drag it somewhere.", &[]);
            },
            Drawer { open: true, ..Default::default() },
        );
        h.run();
        // 500 points hold three 124-point cards a row (the folder card first), so the cards wrap onto lines below.
        let folder = h.get_by_label("Folder TopoTests").rect();
        let first = h.get_by_label("shape00").rect();
        let second = h.get_by_label("shape01").rect();
        assert!((folder.top() - first.top()).abs() < 1.0 && (first.top() - second.top()).abs() < 1.0);
        assert!(first.left() > folder.left());
        let next_row = h.get_by_label("shape02").rect();
        assert!(next_row.top() > first.top() + 100.0);
        assert!(next_row.left() <= folder.left() + 1.0);
        h.get_by_label("Folder TopoTests").click();
        h.run();
        h.get_by_label("TopoTest01");
        assert!(h.query_by_label("shape00").is_none());
        h.get_by_label("\u{2039}").click();
        h.run();
        h.get_by_label("shape00");
        assert_eq!(h.state().folders.get(&Kind::Sdf).map(String::as_str), Some(""));
        set_root(None);
    }

    #[test]
    fn the_scan_finds_files_of_the_right_kind_and_their_pictures() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("geode_library_scan");
        create_folders(&root).unwrap();
        std::fs::write(root.join("SDFs").join("one.sdf"), "{}").unwrap();
        std::fs::write(root.join("SDFs").join("one.sdf.png"), "").unwrap();
        std::fs::write(root.join("SDFs").join("two.txt"), "").unwrap();
        set_root(Some(root.clone()));
        let found = scan(Kind::Sdf).entries;
        set_root(None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "one");
        assert!(found[0].thumbnail.is_some());
    }

    #[test]
    fn the_drawer_lists_what_is_in_the_library() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("geode_library_drawer");
        create_folders(&root).unwrap();
        std::fs::write(root.join("SDFs").join("arrow.sdf"), "{}").unwrap();
        set_root(Some(root));
        let mut h = Harness::builder().with_size(egui::vec2(700.0, 400.0)).build_ui_state(
            |ui, drawer: &mut Drawer| {
                drawer.show(ui, "Drag it somewhere.", &[]);
            },
            Drawer { open: true, ..Default::default() },
        );
        h.run();
        h.get_by_label("arrow");
        set_root(None);
        h.run();
        h.get_by_label("Set a library folder");
    }

    #[test]
    fn renaming_keeps_the_extension_and_refuses_bad_or_taken_names() {
        let root = std::env::temp_dir().join("geode_library_rename");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("arrow.sdf");
        std::fs::write(&file, "{}").unwrap();
        std::fs::write(thumbnail_path(&file), "png").unwrap();
        std::fs::write(root.join("taken.sdf"), "{}").unwrap();
        assert!(renamed_path(&file, " ").is_err());
        assert!(renamed_path(&file, "a/b").is_err());
        assert!(renamed_path(&file, "taken").is_err());
        assert_eq!(renamed_path(&file, "arrow").unwrap(), file, "its own name is not taken");
        let to = rename_entry(&file, "bolt").unwrap();
        assert_eq!(to, root.join("bolt.sdf"));
        assert!(to.is_file() && thumbnail_path(&to).is_file() && !file.exists(), "the picture goes along");
    }

    #[test]
    fn a_duplicate_is_named_copy_then_copy_2() {
        let root = std::env::temp_dir().join("geode_library_duplicate");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("arrow.sdf");
        std::fs::write(&file, "{\"a\":1}").unwrap();
        std::fs::write(thumbnail_path(&file), "png").unwrap();
        let first = duplicate_entry(&file).unwrap();
        let second = duplicate_entry(&file).unwrap();
        assert_eq!((first, second.clone()), (root.join("arrow copy.sdf"), root.join("arrow copy 2.sdf")));
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "{\"a\":1}");
        assert!(thumbnail_path(&second).is_file());
    }

    #[test]
    fn a_right_click_on_a_card_offers_the_tab_s_own_uses() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("geode_library_menu");
        create_folders(&root).unwrap();
        std::fs::write(root.join("SDFs").join("arrow.sdf"), "{}").unwrap();
        set_root(Some(root.clone()));
        let picked = std::sync::Arc::new(Mutex::new(None));
        let seen = picked.clone();
        let mut h = Harness::builder().with_size(egui::vec2(700.0, 400.0)).build_ui_state(
            move |ui, drawer: &mut Drawer| {
                if let Some(Action::Use(path, _, index)) = drawer.show(ui, "", &["Import as Load SDF", "Import as Quad Mesh"]) {
                    *seen.lock().unwrap() = Some((path, index));
                }
            },
            Drawer { open: true, ..Default::default() },
        );
        h.run();
        h.get_by_label("arrow").click_secondary();
        h.run();
        for entry in ["Open", "Import as Load SDF", "Rename…", "Duplicate", "Show in Explorer", "Delete…"] {
            h.get_by_label(entry);
        }
        h.get_by_label("Import as Quad Mesh").click();
        h.run();
        assert_eq!(*picked.lock().unwrap(), Some((root.join("SDFs").join("arrow.sdf"), 1)));
        set_root(None);
    }
}
