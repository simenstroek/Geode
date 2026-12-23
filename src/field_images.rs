//! Fields wired straight into image pins (Combine channels, Split channels, Image levels, an Image output). An image needs
//! a mesh's UVs, which a field has none of, so before a run each such field becomes an extra map of the Bake node whose
//! images it meets: a grey custom map, or the colour map for a vector field on a pin that takes a whole image.

use crate::graph::{Graph, NodeId, NodeKind, PortType};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

fn takes_images(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::ImageCombine | NodeKind::ImageSplit | NodeKind::ImageLevels { .. } | NodeKind::OutImage(_))
}

/// The Bake whose images meet node `start`'s, the fewest image wires away; else the graph's only Bake.
fn bake_for(g: &Graph, start: NodeId) -> Result<NodeId, String> {
    let is_bake = |id: &NodeId| matches!(g.nodes[id].kind, NodeKind::Bake(_));
    let mut links: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
    for (&to, n) in g.nodes.iter().filter(|(_, n)| !n.muted && takes_images(&n.kind)) {
        for port in 0..n.kind.input_count() {
            if let Some((from, k)) = g.input_from(to, port).filter(|(from, _)| g.nodes.contains_key(from))
                && g.output_type_at(from, k) == PortType::Image
            {
                links.entry(to).or_default().insert(from);
                links.entry(from).or_default().insert(to);
            }
        }
    }
    let (mut queue, mut seen) = (VecDeque::from([start]), BTreeSet::from([start]));
    while let Some(id) = queue.pop_front() {
        if is_bake(&id) {
            return Ok(id);
        }
        queue.extend(links.get(&id).into_iter().flatten().filter(|n| seen.insert(**n)));
    }
    let bakes: Vec<NodeId> = g.nodes.iter().filter(|(id, n)| !n.muted && is_bake(id)).map(|(id, _)| *id).collect();
    match bakes[..] {
        [one] => Ok(one),
        [] => Err("a field on an image pin needs a Bake node in the graph: the image is made on its mesh's UVs".into()),
        _ => Err("it is not clear which Bake node's mesh the field on its image pin belongs to: wire one of that Bake's maps into the same image, or add the field to the Bake as a custom map".into()),
    }
}

/// `g` with every field on an image pin baked by a Bake node, or None when there is none. Node ids stay as they are.
pub fn baked(g: &Graph) -> Result<Option<Graph>, String> {
    /// A field's output, and the image pins it feeds.
    type Fed = ((NodeId, usize), Vec<(NodeId, usize)>);
    let mut grey: BTreeMap<NodeId, Vec<Fed>> = BTreeMap::new();
    let mut colour: BTreeMap<NodeId, Vec<Fed>> = BTreeMap::new();
    for (&to, n) in g.nodes.iter().filter(|(_, n)| !n.muted && takes_images(&n.kind)) {
        for port in 0..n.kind.input_count() {
            let Some(src) = g.input_from(to, port).filter(|(from, _)| g.nodes.contains_key(from)) else { continue };
            let whole = match g.output_type_at(src.0, src.1) {
                PortType::Float => false,
                PortType::Vector => !matches!(n.kind, NodeKind::ImageCombine),
                _ => continue,
            };
            let bake = bake_for(g, to).map_err(|e| format!("node {to}: {e}"))?;
            let list = if whole { &mut colour } else { &mut grey }.entry(bake).or_default();
            match list.iter_mut().find(|(s, _)| *s == src) {
                Some((_, pins)) => pins.push((to, port)),
                None => list.push((src, vec![(to, port)])),
            }
        }
    }
    if grey.is_empty() && colour.is_empty() {
        return Ok(None);
    }
    let mut out = g.clone();
    let label = |src: NodeId, otherwise: &str| {
        let name: String = g.nodes[&src].label.iter().flat_map(|l| l.trim().chars()).map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
        if name.is_empty() { otherwise.to_string() } else { name }
    };
    for (bake, fields) in grey {
        let NodeKind::Bake(settings) = &mut out.nodes.get_mut(&bake).unwrap().kind else { continue };
        let (channels, had) = (settings.channels.len(), settings.custom.len());
        for (src, _) in &fields {
            let name = label(src.0, "Mask");
            let taken = |s: &str| settings.custom.iter().any(|c| c == s);
            let free = if taken(&name) { (2..).map(|k| format!("{name}{k}")).find(|s| !taken(s)).unwrap() } else { name };
            settings.custom.push(free);
        }
        // The colour's input and output come after the custom ones.
        for e in &mut out.edges {
            if e.to == bake && e.port == 2 + had {
                e.port += fields.len();
            }
            if e.from == bake && e.from_port == channels + had {
                e.from_port += fields.len();
            }
        }
        for (k, (src, pins)) in fields.into_iter().enumerate() {
            out.connect_from(src.0, src.1, bake, 2 + had + k);
            for (to, port) in pins {
                out.connect_from(bake, channels + had + k, to, port);
            }
        }
    }
    for (bake, fields) in colour {
        let NodeKind::Bake(settings) = &mut out.nodes.get_mut(&bake).unwrap().kind else { continue };
        let (input, output) = (2 + settings.custom.len(), settings.channels.len() + settings.custom.len());
        if settings.color.is_empty() {
            settings.color = label(fields[0].0.0, "Colour");
            let src = fields[0].0;
            out.connect_from(src.0, src.1, bake, input);
        }
        for (src, pins) in fields {
            if out.input_from(bake, input) != Some(src) {
                return Err(format!("node {}: Bake node {bake} already makes a colour map from another field, and it makes only one: use a second Bake for this one", pins[0].0));
            }
            for (to, port) in pins {
                out.connect_from(bake, output, to, port);
            }
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::{Channel, Settings};

    fn bake(g: &mut Graph, custom: &[&str], color: &str) -> NodeId {
        g.add(NodeKind::Bake(Settings { channels: vec![Channel::Normal, Channel::Occlusion], custom: custom.iter().map(|s| s.to_string()).collect(), color: color.into(), ..Default::default() }), [0.0; 2])
    }

    fn settings(g: &Graph, id: NodeId) -> &Settings {
        let NodeKind::Bake(s) = &g.nodes[&id].kind else { panic!("not a bake") };
        s
    }

    #[test]
    fn a_graph_without_a_field_on_an_image_pin_is_left_alone() {
        let mut g = Graph::default();
        let b = bake(&mut g, &[], "");
        let combine = g.add(NodeKind::ImageCombine, [0.0; 2]);
        g.connect(b, combine, 0);
        assert!(baked(&g).unwrap().is_none());
    }

    /// The Bake that shares the image is taken, one map serves two pins, and the colour's pins move behind the new map.
    #[test]
    fn a_field_on_an_image_pin_becomes_a_map_of_the_bake_it_meets() {
        let mut g = Graph::default();
        let _other = bake(&mut g, &[], "");
        let b = bake(&mut g, &["Mask"], "Paint");
        let (old, paint, field) = (g.add(NodeKind::Float(0.1), [0.0; 2]), g.add(NodeKind::Vec3([0.1; 3]), [0.0; 2]), g.add(NodeKind::Float(0.5), [0.0; 2]));
        let (split, combine, out, second) = (g.add(NodeKind::ImageSplit, [0.0; 2]), g.add(NodeKind::ImageCombine, [0.0; 2]), g.add(NodeKind::OutImage(Default::default()), [0.0; 2]), g.add(NodeKind::OutImage(Default::default()), [0.0; 2]));
        g.connect(old, b, 2);
        g.connect(paint, b, 3);
        g.connect(b, split, 0);
        g.connect(split, combine, 0);
        g.connect(field, combine, 2);
        g.connect(field, combine, 3);
        g.connect(combine, out, 0);
        g.connect_from(b, 3, second, 0);
        let r = baked(&g).unwrap().unwrap();
        assert_eq!(settings(&r, b).custom, ["Mask", "Mask2"]);
        assert_eq!((r.input_from(b, 2), r.input_from(b, 3), r.input_from(b, 4)), (Some((old, 0)), Some((field, 0)), Some((paint, 0))));
        assert_eq!((r.input_from(combine, 2), r.input_from(combine, 3)), (Some((b, 3)), Some((b, 3))));
        assert_eq!((r.input_from(combine, 0), r.input_from(second, 0)), (Some((split, 0)), Some((b, 4))));
        assert!(baked(&r).unwrap().is_none(), "nothing left to do");
    }

    /// A vector is a colour on a pin that takes a whole image, and a grey map on one channel.
    #[test]
    fn a_vector_becomes_the_colour_map_and_only_one_fits() {
        let mut g = Graph::default();
        let b = bake(&mut g, &[], "");
        let (one, two) = (g.add(NodeKind::Vec3([0.1; 3]), [0.0; 2]), g.add(NodeKind::Vec3([0.2; 3]), [0.0; 2]));
        let (out, combine, second) = (g.add(NodeKind::OutImage(Default::default()), [0.0; 2]), g.add(NodeKind::ImageCombine, [0.0; 2]), g.add(NodeKind::OutImage(Default::default()), [0.0; 2]));
        g.nodes.get_mut(&one).unwrap().label = Some("wall paint".into());
        g.connect(one, out, 0);
        g.connect(two, combine, 1);
        let r = baked(&g).unwrap().unwrap();
        assert_eq!((settings(&r, b).custom.len(), settings(&r, b).color.as_str()), (1, "wall_paint"));
        assert_eq!((r.input_from(combine, 1), r.input_from(out, 0)), (Some((b, 2)), Some((b, 3))));
        g.connect(two, second, 0);
        assert!(baked(&g).unwrap_err().contains("only one"));
    }

    #[test]
    fn without_a_bake_or_with_several_unrelated_ones_it_says_so() {
        let mut g = Graph::default();
        let field = g.add(NodeKind::Float(0.5), [0.0; 2]);
        let out = g.add(NodeKind::OutImage(Default::default()), [0.0; 2]);
        g.connect(field, out, 0);
        assert!(baked(&g).unwrap_err().contains("needs a Bake"));
        bake(&mut g, &[], "");
        assert!(baked(&g).unwrap().is_some());
        bake(&mut g, &[], "");
        assert!(baked(&g).unwrap_err().contains("not clear which Bake"));
    }
}
