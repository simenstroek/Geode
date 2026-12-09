//! Whether a newer release is on GitHub: asked once per start, in the background, with Windows' own curl.exe (no HTTP
//! library needed). Until the answer comes, or when there is none (offline), nothing is shown.

use std::sync::OnceLock;

const API: &str = "https://api.github.com/repos/simenstroek/Geode/releases/latest";
pub const PAGE: &str = "https://github.com/simenstroek/Geode/releases/latest";

/// The latest release's version (its tag without the `v`), once known.
static LATEST: OnceLock<String> = OnceLock::new();
static STARTED: std::sync::Once = std::sync::Once::new();

/// Some(true): a newer release exists; Some(false): this is the latest; None: not known (yet).
pub fn newer(ctx: &eframe::egui::Context) -> Option<bool> {
    STARTED.call_once(|| {
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("curl");
            cmd.args(["-sf", "-m", "10", "-H", "User-Agent: Geode", API]);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // no console window
            let Ok(out) = cmd.output() else { return };
            let tag = serde_json::from_slice::<serde_json::Value>(&out.stdout).ok().and_then(|v| v["tag_name"].as_str().map(|t| t.trim_start_matches('v').to_string()));
            if let Some(tag) = tag {
                let _ = LATEST.set(tag);
                ctx.request_repaint();
            }
        });
    });
    LATEST.get().map(|latest| is_newer(latest, env!("CARGO_PKG_VERSION")))
}

/// Opens the release page in the default browser. egui's own `open_url` does nothing here: eframe is built without its
/// "links" feature (and the webbrowser crate), so Windows is asked directly.
pub fn open_page() {
    let _ = std::process::Command::new("explorer").arg(PAGE).spawn();
}

/// Whether version `a` (like "0.27.1") is later than `b`, comparing the numbers in order.
fn is_newer(a: &str, b: &str) -> bool {
    let nums = |v: &str| v.split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    nums(a) > nums(b)
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_compare_by_number() {
        assert!(super::is_newer("0.27.10", "0.27.9"));
        assert!(super::is_newer("1.0.0", "0.99.99"));
        assert!(!super::is_newer("0.27.1", "0.27.1"));
        assert!(!super::is_newer("0.26.0", "0.27.1"));
    }
}
