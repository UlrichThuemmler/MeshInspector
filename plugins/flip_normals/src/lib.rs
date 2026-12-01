//! Example plugin of the kind "mesh script": no panel, one click, changed mesh.
//!
//! Flips normals and winding of the selected meshes (or of all meshes when nothing is
//! selected) and publishes the result as the variant "Normals flipped" (German:
//! "Normalen umgedreht"). Running it
//! again on that variant flips everything back.

use meshinspector_plugin::{export_plugin, tr, Job, MeshData, Plugin};

#[derive(Default)]
struct FlipNormals;

impl Plugin for FlipNormals {
    // No panel: starting the plugin from the list runs action 0 directly.
    const HAS_PANEL: bool = false;

    fn run(&mut self, _action: u32, job: &Job) {
        let scene = job.scene();
        let selected = scene.selected_meshes();
        let count = scene.mesh_count();

        for mesh in scene.meshes() {
            if job.cancelled() {
                return;
            }
            if !selected.is_empty() && !selected.contains(&mesh.index) {
                continue;
            }
            job.progress(mesh.index as f32 / count as f32, mesh.name);

            let normals: Vec<[f32; 3]> =
                mesh.normals.iter().map(|n| [-n[0], -n[1], -n[2]]).collect();
            // Swapping the last two corners reverses the winding: (v0,v1,v2) → (v0,v2,v1).
            let indices: Vec<u32> = mesh
                .indices
                .chunks_exact(3)
                .flat_map(|t| [t[0], t[2], t[1]])
                .collect();
            // The edge flags are tied to the corner order. Edge 0 (v0,v1) becomes the
            // new edge 2 (v1,v0) and vice versa; edge 1 (v1,v2) stays edge 1 (v2,v1).
            let edge_flags: Vec<u8> = mesh
                .edge_flags
                .iter()
                .map(|f| (f & 0b010) | ((f & 0b001) << 2) | ((f & 0b100) >> 2))
                .collect();

            job.replace_mesh(
                mesh.index,
                &MeshData {
                    normals: Some(&normals),
                    indices: &indices,
                    edge_flags: Some(&edge_flags),
                    ..MeshData::from_view(&mesh)
                },
            );
        }
        job.commit(tr("Normals flipped", "Normalen umgedreht"));
    }
}

export_plugin!(FlipNormals);
