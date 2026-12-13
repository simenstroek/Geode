//! Layers of the SDF Composer drawn as meshes: a layer switched to it (the grid icon in its row) is meshed with surface
//! nets when it is not the one being edited, and the viewport rasterises that mesh instead of ray marching its shapes, so
//! each march step only walks the active layer's. Layers do not blend with each other, so the picture is the same but
//! for the mesh's resolution.

use crate::sdf_file::Node;
use crate::sdf_model::LayerField;
use rayon::prelude::*;

/// Samples along the longest side of a layer's mesh: fine, since it is only rebuilt when the layer changes.
pub const SAMPLES: usize = 400;

pub struct LayerMesh {
    /// Changes with every mesh built, so the GPU knows when to upload again.
    pub id: u64,
    /// Position, normal, then the colour of the shape that shapes the surface there (as stored in the file).
    pub vertices: Vec<[f32; 9]>,
    pub indices: Vec<u32>,
}

/// The node at a tree path.
fn node_at<'a>(nodes: &'a [Node], path: &[usize]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get(*first)?;
    if rest.is_empty() { Some(node) } else { node_at(node.children.as_deref().unwrap_or(&[]), rest) }
}

/// The mesh of one layer, its vertices coloured like its shapes (`shapes`: the layer's assembly's tree).
pub fn build(field: &LayerField, shapes: &[Node], samples: usize, id: u64, give_up: &dyn Fn() -> bool) -> Result<LayerMesh, String> {
    let raw = crate::sdf_mesh::raw_mesh_from_fields(std::slice::from_ref(field), samples, give_up)?;
    let vertices = raw
        .positions
        .par_iter()
        .zip(&raw.normals)
        .map(|(p, n)| {
            // The raw mesh is Z up, for export: back to the file's axes.
            let (p, n) = ([p[0], p[2], -p[1]], [n[0], n[2], -n[1]]);
            let color = field.owner_in_file(p.map(f64::from)).and_then(|path| node_at(shapes, &path)).map_or([0.8, 0.8, 0.8], |node| node.color.map(|c| c.clamp(0.0, 1.0) as f32));
            [p[0], p[1], p[2], n[0], n[1], n[2], color[0], color[1], color[2]]
        })
        .collect();
    Ok(LayerMesh { id, vertices, indices: raw.triangles.iter().flatten().copied().collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// G2_Exp01's Body layer at the default samples: how long a mesh takes (GEODE_SDF names another file).
    #[test]
    #[ignore = "timing on a library file"]
    fn time_a_layer_mesh() {
        let path = std::env::var("GEODE_SDF").unwrap_or_else(|_| "H:/My Drive/GeodeLibrary/SDFs/Vehicles/G2_Exp01.sdf".into());
        let file = crate::sdf_file::SdfFile::load(std::path::Path::new(&path)).unwrap();
        let fields = crate::sdf_model::layer_fields(&file);
        for (i, field) in fields.iter().enumerate() {
            let t = std::time::Instant::now();
            let samples = std::env::var("GEODE_SAMPLES").map_or(SAMPLES, |s| s.parse().unwrap());
            let mesh = build(field, &file.assemblies[file.layers[i].assembly].shapes, samples, 1, &|| false).unwrap();
            eprintln!("layer {i} ({}): {} triangles in {:.2} s", field.name, mesh.indices.len() / 3, t.elapsed().as_secs_f32());
        }
    }

    #[test]
    fn a_layer_mesh_takes_its_shapes_colours() {
        let json = r#"{"version":[0,6,1],"environment":{},"assemblies":[{"resolution":5,"shapes":[
            {"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1],"color":[1,0,0],"mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,"mirror_blend":0,"brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,"repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"},
            {"name":"","hidden":false,"type":"shape","position":[3,0,0],"rotation":[0,0,0],"scale":[1,1,1],"color":[0,0,1],"mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,"mirror_blend":0,"brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,"repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}]}],
            "layers":[{"name":"L","assembly":0,"hidden":false,"position":[0,2,0],"rotation":[0,0,0],"scale":[1,1,1]}]}"#;
        let file = crate::sdf_file::SdfFile::from_json(json).unwrap();
        let fields = crate::sdf_model::layer_fields(&file);
        let mesh = build(&fields[0], &file.assemblies[0].shapes, 60, 1, &|| false).unwrap();
        assert!(mesh.indices.len() > 300);
        // Placed by the layer: centred 2 up. The left ball red, the right one blue (where they meet, either).
        let mean_y = mesh.vertices.iter().map(|v| v[1]).sum::<f32>() / mesh.vertices.len() as f32;
        assert!((mean_y - 2.0).abs() < 0.05, "{mean_y}");
        for v in mesh.vertices.iter().filter(|v| (v[0] - 1.5).abs() > 0.2) {
            let expected = if v[0] < 1.5 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] };
            assert_eq!([v[6], v[7], v[8]], expected, "{v:?}");
        }
    }
}
