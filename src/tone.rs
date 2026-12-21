//! One colour per kind of message wherever a status line or a log shows one: failures red, warnings yellow, finished work
//! green (saved, written, done), anything else grey. Read from the message itself, so every message is coloured the same
//! way wherever it is set.

use eframe::egui::{self, Color32};

/// The colours, for messages whose kind is known where they are shown (a panel's warning, an error from a load).
pub const FAILURE: Color32 = Color32::from_rgb(235, 95, 85);
pub const WARNING: Color32 = Color32::from_rgb(235, 195, 70);
pub const SUCCESS: Color32 = Color32::from_rgb(115, 205, 115);
/// The active node of a multiple selection (the last one picked): the source that Align and similar tools work from.
/// The viewport draws it in the same green (`composer_view.wgsl`, ACTIVE_GREEN).
pub const ACTIVE: Color32 = Color32::from_rgb(75, 160, 62);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Failure,
    Warning,
    Success,
    Plain,
}

impl Tone {
    pub fn of(msg: &str) -> Tone {
        // "0 run(s) failed" in a run's summary is not a failure.
        let m = msg.to_lowercase().replace(" 0 run(s) failed", "");
        let m = m.trim_start();
        if ["failed", "could not", "cannot", "error", "not found", "stopped unexpectedly"].iter().any(|w| m.contains(w)) {
            Tone::Failure
        } else if ["warning", "unsaved", "(slow)"].iter().any(|w| m.contains(w)) {
            Tone::Warning
        } else if ["saved", "opened", "wrote", "exported", "done", "restored", "added"].iter().any(|w| m.starts_with(w))
            || [" written", " ready", " placed in", " applied"].iter().any(|w| m.contains(w))
        {
            Tone::Success
        } else {
            Tone::Plain
        }
    }

    pub fn colour(self) -> Option<Color32> {
        match self {
            Tone::Failure => Some(FAILURE),
            Tone::Warning => Some(WARNING),
            Tone::Success => Some(SUCCESS),
            Tone::Plain => None,
        }
    }
}

/// A status or log line in its colour (grey when it is neither good nor bad).
pub fn label(ui: &mut egui::Ui, msg: &str) -> egui::Response {
    match Tone::of(msg).colour() {
        Some(c) => ui.colored_label(c, msg),
        None => ui.weak(msg),
    }
}

#[cfg(test)]
mod tests {
    use super::Tone::{self, *};

    #[test]
    fn messages_get_the_colour_of_what_happened() {
        for (msg, tone) in [
            ("Saved the mesh graph H:/a.meshgraph", Success),
            ("Mesh graph: 2 file(s) written", Success),
            ("done: 1 file(s) written, 0 run(s) failed, in 64.4 s", Success),
            ("done: 1 file(s) written, 2 run(s) failed, in 64.4 s", Failure),
            ("wrote C:/out/rock.obj", Success),
            ("Mesh graph preview ready (nothing written to your folders)", Success),
            ("Scatter on Surface: 27 copies placed in 3.6 s", Success),
            ("Mesh graph failed: the Remesh node has nothing connected", Failure),
            ("FAILED: no mesh", Failure),
            ("Could not save a.noisegraph: access denied", Failure),
            ("The shader could not be built (details in crash.log)", Failure),
            ("  warning: this mesh is not closed (3 open edge(s))", Warning),
            ("Saved the mesh graph a. It uses b, which has unsaved changes in the Noise graph tab", Warning),
            ("Scatter on Surface: too many cells, so copies are placed live (slow); a bigger cell helps", Warning),
            ("compiled the field in 25.8 s", Plain),
            ("rock: 31904 triangles, distance grid 128×96×110", Plain),
            ("", Plain),
        ] {
            assert_eq!(Tone::of(msg), tone, "{msg}");
        }
    }
}

/// The box a panel's content (the layers, the outliner, the library cards) sits in: a little darker than the panel (the theme's panel colour at 70%).
pub fn content_frame(ui: &egui::Ui) -> egui::Frame {
    let panel = ui.visuals().panel_fill;
    egui::Frame::NONE.fill({ let dim = |c: u8| (u16::from(c) * 8 / 10) as u8; Color32::from_rgb(dim(panel.r()), dim(panel.g()), dim(panel.b())) }).corner_radius(3).inner_margin(4)
}
