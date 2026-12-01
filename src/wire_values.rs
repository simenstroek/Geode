//! Labels on wires: the range of every float and vector wire's value, sampled on a grid on the GPU (approximate: the true
//! range can be wider than the samples show), on a worker thread once the graph has stopped changing for a moment.
use crate::graph::{Graph, NodeId, NodeKind, PortType};
use eframe::wgpu;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Text per wire source: (node, output port).
pub type Labels = BTreeMap<(NodeId, usize), String>;

/// How long the graph must stay the same before its values are sampled again.
const SETTLE: Duration = Duration::from_millis(300);

struct Job {
    key: u64,
    graph: Graph,
    flat: bool,
    maps: crate::terrain_maps::TerrainMaps,
}

/// One graph view's wire values: call `update` every frame while labels are shown, then read `labels`.
pub struct WireValues {
    tx: mpsc::Sender<Job>,
    rx: mpsc::Receiver<(u64, Labels)>,
    seen: Option<(u64, Instant)>,
    sent: Option<u64>,
    /// A sample was asked for and has not come back.
    waiting: bool,
    pub labels: Labels,
    /// Ranges of whole maps (Erosion outputs) by wire, with the map's address: computed once per map.
    maps: BTreeMap<(NodeId, usize), (usize, String)>,
}

/// The tab's wire values when labels are `on` (started on first use), updated for `graph` (see `WireValues::update`).
pub fn refresh<'a>(
    slot: &'a mut Option<WireValues>,
    on: bool,
    rs: &eframe::egui_wgpu::RenderState,
    ctx: &eframe::egui::Context,
    graph: &Graph,
    flat: bool,
    make: impl FnOnce() -> Option<(Graph, crate::terrain_maps::TerrainMaps)>,
) -> Option<&'a mut WireValues> {
    if !on {
        return None;
    }
    let wv = slot.get_or_insert_with(|| WireValues::new(rs.device.clone(), rs.queue.clone()));
    wv.update(ctx, graph, flat, make);
    Some(wv)
}

impl WireValues {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> WireValues {
        let (tx, jobs) = mpsc::channel::<Job>();
        let (done, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(mut job) = jobs.recv() {
                // Only the newest graph matters.
                while let Ok(newer) = jobs.try_recv() {
                    job = newer;
                }
                if done.send((job.key, sample(&device, &queue, &job.graph, job.flat, &job.maps))).is_err() {
                    break;
                }
            }
        });
        WireValues { tx, rx, seen: None, sent: None, waiting: false, labels: Labels::new(), maps: BTreeMap::new() }
    }

    /// `graph` is the one shown (its changes start a new sample); `flat`: it is a terrain (sampled over the square z = 0,
    /// x and y 0 to 1), otherwise over the unit cube. `make` gives the graph to evaluate (lowered as the tab's own
    /// evaluator does) and the terrain maps its Map nodes read; it is only called when a new sample is due.
    pub fn update(&mut self, ctx: &eframe::egui::Context, graph: &Graph, flat: bool, make: impl FnOnce() -> Option<(Graph, crate::terrain_maps::TerrainMaps)>) {
        while let Ok((key, labels)) = self.rx.try_recv() {
            if Some(key) == self.sent {
                self.labels = labels;
                self.waiting = false;
            }
        }
        let key = key(graph);
        match self.seen {
            Some((k, _)) if k == key => {}
            _ => self.seen = Some((key, Instant::now())),
        }
        let since = self.seen.map_or(Duration::ZERO, |(_, t)| t.elapsed());
        if self.sent != Some(key) {
            if since >= SETTLE {
                self.sent = Some(key);
                match make() {
                    Some((graph, maps)) => {
                        self.waiting = true;
                        let _ = self.tx.send(Job { key, graph, flat, maps });
                    }
                    None => self.labels.clear(),
                }
            } else {
                ctx.request_repaint_after(SETTLE - since);
            }
        }
        if self.waiting {
            crate::profile::mark("wake: wire values sampling");
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl WireValues {
    /// The label of a wire that carries a whole map (an Erosion node's output), computed once per map.
    pub fn map_label(&mut self, wire: (NodeId, usize), map: &std::sync::Arc<Vec<f32>>) -> Option<String> {
        let addr = std::sync::Arc::as_ptr(map) as usize;
        if self.maps.get(&wire).is_none_or(|(a, _)| *a != addr) {
            let text = range(map).map(|r| text(&[r]))?;
            self.maps.insert(wire, (addr, text));
        }
        self.maps.get(&wire).map(|(_, t)| t.clone())
    }
}

/// The graph without where its nodes sit (moving a node changes no value).
pub(crate) fn key(graph: &Graph) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut g = graph.clone();
    for n in g.nodes.values_mut() {
        n.pos = [0.0; 2];
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&g).unwrap_or_default().hash(&mut h);
    h.finish()
}

/// Every float and vector wire's source in `graph`: (the wire's source as drawn, the source in `lowered` that feeds the
/// same input, whether it is a vector). Lowering moves some wires (a generator's displacement output gets its own node).
fn probes(graph: &Graph, lowered: &Graph) -> Vec<((NodeId, usize), (NodeId, usize), bool)> {
    let mut out: Vec<((NodeId, usize), (NodeId, usize), bool)> = Vec::new();
    for e in &graph.edges {
        let vector = match graph.output_type_at(e.from, e.from_port) {
            PortType::Float => false,
            PortType::Vector => true,
            _ => continue,
        };
        if out.iter().any(|p| p.0 == (e.from, e.from_port)) {
            continue;
        }
        let Some((src, port)) = lowered.input_from(e.to, e.port) else { continue };
        let Some(n) = lowered.nodes.get(&src) else { continue };
        // The code generator reads a node with several outputs whole, except Separate's components and output 0.
        if port > 0 && n.kind.output_count() > 1 && !matches!(n.kind, NodeKind::Separate) {
            continue;
        }
        out.push(((e.from, e.from_port), (src, port), vector && !matches!(n.kind, NodeKind::Separate)));
    }
    out
}

/// The sampled range of every wire, as label text.
fn sample(device: &wgpu::Device, queue: &wgpu::Queue, graph: &Graph, flat: bool, maps: &crate::terrain_maps::TerrainMaps) -> Labels {
    let lowered = graph.lowered();
    let probes = probes(graph, &lowered);
    let mut labels = Labels::new();
    if probes.is_empty() {
        return labels;
    }
    let n = if flat { 64 } else { 16 };
    let list: Vec<(NodeId, usize)> = probes.iter().map(|p| p.1).collect();
    let read = |ev: &crate::export::Evaluator, k: usize, vector: bool| -> Option<String> {
        let ranges: Vec<(f32, f32)> = (0..if vector { 3 } else { 1 }).map(|c| range(&ev.eval_probe(k, c, n, flat))).collect::<Option<_>>()?;
        Some(text(&ranges))
    };
    match crate::export::Evaluator::probes(device, queue, &lowered, maps, &list) {
        Ok(ev) => {
            for (k, p) in probes.iter().enumerate() {
                if let Some(t) = read(&ev, k, p.2) {
                    labels.insert(p.0, t);
                }
            }
        }
        // Something in the graph does not compile: try the wires one by one, so the others still get labels.
        Err(_) => {
            for p in &probes {
                if let Ok(ev) = crate::export::Evaluator::probes(device, queue, &lowered, maps, &[p.1])
                    && let Some(t) = read(&ev, 0, p.2)
                {
                    labels.insert(p.0, t);
                }
            }
        }
    }
    labels
}

pub(crate) fn range(v: &[f32]) -> Option<(f32, f32)> {
    let mut it = v.iter().copied().filter(|x| x.is_finite());
    let first = it.next()?;
    Some(it.fold((first, first), |(lo, hi), x| (lo.min(x), hi.max(x))))
}

fn num(v: f32) -> String {
    let a = v.abs();
    let s = if a >= 1000.0 { format!("{v:+.0}") } else if a >= 100.0 { format!("{v:+.1}") } else { format!("{v:+.2}") };
    // "+0.00" reads better as "0".
    if s.trim_start_matches(['+', '-']).chars().all(|c| c == '0' || c == '.') { "0".into() } else { s }
}

/// "≈ -0.40 / +1.20" for a float; one line per component for a vector.
pub fn text(ranges: &[(f32, f32)]) -> String {
    match ranges {
        [(lo, hi)] => format!("≈ {} / {}", num(*lo), num(*hi)),
        _ => ranges.iter().zip(["X", "Y", "Z"]).map(|((lo, hi), axis)| format!("{axis}: {} / {}", num(*lo), num(*hi))).collect::<Vec<_>>().join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_short() {
        assert_eq!(text(&[(-0.4, 1.2)]), "≈ -0.40 / +1.20");
        assert_eq!(text(&[(0.0, 250.0)]), "≈ 0 / +250.0");
        assert_eq!(text(&[(-0.3, 0.2), (-1.0, 0.0), (-0.5, -0.2)]), "X: -0.30 / +0.20\nY: -1.00 / 0\nZ: -0.50 / -0.20");
    }

    #[test]
    fn wire_ranges_are_sampled_on_the_gpu() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        // Position -> Separate (x: 0 to 1) -> times 3 (0 to 3); Position itself is a vector.
        let mut g = Graph::default();
        let pos = g.add(NodeKind::Position { scale: [1.0; 3] }, [0.0; 2]);
        let sep = g.add(NodeKind::Separate, [0.0; 2]);
        let mul = g.add(NodeKind::Math { op: crate::graph::MathOp::Multiply, a: 0.0, b: 3.0, c: 0.0 }, [0.0; 2]);
        let out = g.add(NodeKind::OutDensity, [0.0; 2]);
        g.connect(pos, sep, 0);
        g.connect_from(sep, 0, mul, 0);
        g.connect(mul, out, 0);
        let labels = sample(&gpu.device, &gpu.queue, &g, false, &Default::default());
        let bounds = |s: &str| -> Vec<f32> { s.trim_start_matches("≈ ").split(" / ").map(|v| v.parse().unwrap()).collect() };
        let x = bounds(&labels[&(sep, 0)]);
        assert!(x[0] > -0.01 && x[0] < 0.05 && x[1] > 0.95 && x[1] < 1.01, "{labels:?}");
        let m = bounds(&labels[&(mul, 0)]);
        assert!(m[0] < 0.15 && m[1] > 2.85 && m[1] < 3.01, "{labels:?}");
        assert!(labels[&(pos, 0)].starts_with("X: "), "{labels:?}");
    }
}
