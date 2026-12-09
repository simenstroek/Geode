//! Portable file paths: a graph names other files (a Load SDF, a Quad Mesh, a heightmap...). Saving stores each path twice:
//! the absolute path as before, and `<field>_rel`, the path from the saved file's own folder. Loading takes the absolute
//! path if it exists, else the relative one, else (files saved before this) the longest tail of the absolute path that
//! exists under one of the saved file's parent folders (a library moved to another drive). It works on the graph's JSON,
//! so every node with a `file` or `path` setting is covered without per-node code (the structs ignore the `_rel` key).

use crate::graph::Graph;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

const FIELDS: [&str; 2] = ["file", "path"];

fn parts(p: &Path) -> Vec<String> {
    p.components().filter(|c| !matches!(c, Component::CurDir)).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect()
}

/// `target` from the folder `base`, with `/` separators; None when they are on different drives (or not absolute).
pub fn relative(target: &Path, base: &Path) -> Option<String> {
    if !target.is_absolute() || !base.is_absolute() {
        return None;
    }
    let (t, b) = (parts(target), parts(base));
    let same = t.iter().zip(&b).take_while(|(x, y)| x.eq_ignore_ascii_case(y)).count();
    if same == 0 {
        return None;
    }
    let mut out: Vec<&str> = vec![".."; b.len() - same];
    out.extend(t[same..].iter().map(String::as_str));
    Some(out.join("/"))
}

fn join_clean(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for c in Path::new(rel).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// Old files: the longest tail of `abs` that exists under the saved file's folder or any folder above it.
fn by_tail(abs: &str, folder: &Path) -> Option<PathBuf> {
    let p = parts(Path::new(abs));
    let names: Vec<&String> = p.iter().filter(|s| !s.ends_with(':') && s.as_str() != "\\" && s.as_str() != "/").collect();
    (0..names.len()).find_map(|i| {
        let tail: PathBuf = names[i..].iter().collect();
        folder.ancestors().map(|a| a.join(&tail)).find(|c| c.exists())
    })
}

/// The path to use for a stored `abs` (+ `rel`) in a graph saved in `folder`, and which way it was found.
pub fn resolve(abs: &str, rel: &str, folder: &Path) -> Option<(PathBuf, &'static str)> {
    if abs.is_empty() || abs.starts_with('{') || !Path::new(abs).is_absolute() || Path::new(abs).exists() {
        return None;
    }
    if !rel.is_empty() {
        let c = join_clean(folder, rel);
        if c.exists() {
            return Some((c, "the relative path"));
        }
    }
    by_tail(abs, folder).map(|c| (c, "the same tail under the library folder"))
}

fn each_params(v: &mut Value, mut f: impl FnMut(&mut serde_json::Map<String, Value>)) {
    let Some(nodes) = v.get_mut("nodes").and_then(Value::as_object_mut) else { return };
    for n in nodes.values_mut() {
        if let Some(Value::Object(kind)) = n.get_mut("kind") {
            for p in kind.values_mut() {
                if let Value::Object(params) = p {
                    f(params);
                }
            }
        }
    }
}

fn folder_of(file: &Path) -> PathBuf {
    let f = if file.is_absolute() { file.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(file) };
    f.parent().map(Path::to_path_buf).unwrap_or(f)
}

/// Graph JSON about to be written to `file` (or a landscape project holding one): adds the relative paths.
pub fn save_text(text: &str, file: &Path) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(text) else { return text.to_string() };
    let folder = folder_of(file);
    if let Some(Value::String(inner)) = v.get("graph") {
        let inner = save_text(inner, file);
        v["graph"] = Value::String(inner);
        return serde_json::to_string(&v).unwrap_or_else(|_| text.to_string());
    }
    each_params(&mut v, |params| {
        for key in FIELDS {
            let rel = format!("{key}_rel");
            let r = params.get(key).and_then(Value::as_str).and_then(|a| relative(Path::new(a), &folder));
            match r {
                Some(r) => {
                    params.insert(rel, Value::String(r));
                }
                None => {
                    params.shift_remove(&rel);
                }
            }
        }
    });
    serde_json::to_string_pretty(&v).unwrap_or_else(|_| text.to_string())
}

/// Graph JSON read from `file`: paths that do not exist are replaced by the relative or tail match (logged).
pub fn load_text(text: &str, file: &Path) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(text) else { return text.to_string() };
    if let Some(Value::String(inner)) = v.get("graph") {
        let inner = load_text(inner, file);
        v["graph"] = Value::String(inner);
        return serde_json::to_string(&v).unwrap_or_else(|_| text.to_string());
    }
    let folder = folder_of(file);
    let mut changed = false;
    each_params(&mut v, |params| {
        for key in FIELDS {
            let (Some(abs), rel) = (params.get(key).and_then(Value::as_str).map(String::from), params.get(&format!("{key}_rel")).and_then(Value::as_str).unwrap_or("").to_string()) else { continue };
            if let Some((found, how)) = resolve(&abs, &rel, &folder) {
                eprintln!("{}: {abs} not found; using {} ({how})", file.display(), found.display());
                params.insert(key.into(), Value::String(found.to_string_lossy().into_owned()));
                changed = true;
            }
        }
    });
    if changed { serde_json::to_string_pretty(&v).unwrap_or_else(|_| text.to_string()) } else { text.to_string() }
}

/// Reads a graph file with its paths resolved.
pub fn read_graph(file: &Path) -> Result<Graph, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    Graph::from_json(&load_text(&text, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/scratch/paths").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn graph_with(file: &str) -> String {
        format!(r#"{{"nodes":{{"1":{{"kind":{{"LoadSdf":{{"file":{}}}}},"pos":[0,0]}}}},"edges":[]}}"#, serde_json::to_string(file).unwrap())
    }

    fn file_of(text: &str) -> (String, Option<String>) {
        let v: Value = serde_json::from_str(text).unwrap();
        let p = &v["nodes"]["1"]["kind"]["LoadSdf"];
        (p["file"].as_str().unwrap().into(), p["file_rel"].as_str().map(String::from))
    }

    #[test]
    fn moved_folder_is_found_by_the_relative_path() {
        let d = scratch("moved");
        std::fs::create_dir_all(d.join("a/SDFs")).unwrap();
        std::fs::create_dir_all(d.join("a/Graphs")).unwrap();
        std::fs::write(d.join("a/SDFs/x.sdf"), "x").unwrap();
        let abs = d.join("a/SDFs/x.sdf");
        let saved = save_text(&graph_with(&abs.to_string_lossy()), &d.join("a/Graphs/g.meshgraph"));
        assert_eq!(file_of(&saved).1.as_deref(), Some("../SDFs/x.sdf"));
        std::fs::rename(d.join("a"), d.join("b")).unwrap();
        let loaded = file_of(&load_text(&saved, &d.join("b/Graphs/g.meshgraph"))).0;
        assert!(Path::new(&loaded).exists() && loaded.contains("b"), "{loaded}");
    }

    #[test]
    fn old_file_with_wrong_drive_is_found_by_tail() {
        let d = scratch("tail");
        std::fs::create_dir_all(d.join("lib/SDFs")).unwrap();
        std::fs::create_dir_all(d.join("lib/Mesh Graphs")).unwrap();
        std::fs::write(d.join("lib/SDFs/x.sdf"), "x").unwrap();
        let old = graph_with("Q:\\My Drive\\GeodeLibrary\\SDFs\\x.sdf");
        let loaded = file_of(&load_text(&old, &d.join("lib/Mesh Graphs/g.meshgraph"))).0;
        assert!(Path::new(&loaded).exists(), "{loaded}");
    }

    #[test]
    fn other_drive_keeps_only_the_absolute_path() {
        let d = scratch("drive");
        let text = graph_with("Q:\\elsewhere\\x.sdf");
        assert_eq!(file_of(&save_text(&text, &d.join("g.meshgraph"))).1, None);
    }

    /// The real library graph names a G: path; read in place (read-only), it must resolve to the H: library.
    #[test]
    fn library_rock_island_finds_its_sdf() {
        let f = Path::new("H:/My Drive/GeodeLibrary/Mesh Graphs/RockIsland.meshgraph");
        let Ok(text) = std::fs::read_to_string(f) else { return };
        let (before, _) = file_of_kind(&text, "LoadSdf");
        let after = file_of_kind(&load_text(&text, f), "LoadSdf").0;
        eprintln!("{before} -> {after}");
        assert!(Path::new(&after).exists(), "{after}");
    }

    fn file_of_kind(text: &str, kind: &str) -> (String, ()) {
        let v: Value = serde_json::from_str(text).unwrap();
        let n = v["nodes"].as_object().unwrap().values().find_map(|n| n["kind"].get(kind)).unwrap();
        (n["file"].as_str().unwrap().into(), ())
    }

    #[test]
    fn check_accepts_a_path_a_load_would_find() {
        let d = scratch("check");
        std::fs::create_dir_all(d.join("lib/SDFs")).unwrap();
        std::fs::create_dir_all(d.join("lib/Mesh Graphs")).unwrap();
        std::fs::write(d.join("lib/SDFs/x.sdf"), "x").unwrap();
        let g = d.join("lib/Mesh Graphs/g.meshgraph");
        std::fs::write(&g, graph_with("Q:/My Drive/Lib/SDFs/x.sdf")).unwrap();
        let (errors, _) = crate::agent_cli::validate(&g).unwrap();
        assert!(!errors.iter().any(|e| e.contains("does not exist")), "{errors:?}");
    }
}
