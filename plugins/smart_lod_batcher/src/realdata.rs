//! Replaying problems from real assets as tests.
//!
//! The plugin crate cannot read FBX. With the environment variable `SLB_DUMP_DIR` set,
//! the plugin writes every source mesh it loads into that folder (`plugin.rs`, `load`);
//! the tests below read such dumps and run the pipeline on them. They are ignored
//! unless the dumps exist, so a fresh checkout stays green without the sample files.

use crate::math::{V2, V3};
use crate::mesh::{SectionRange, WorkMesh};

const MAGIC: &[u8; 8] = b"SLBMESH1";

/// Positions and triangles of a mesh, welded as the plugin sees it. Normals and UVs are
/// not needed to replay geometry problems.
pub fn encode(mesh: &WorkMesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + mesh.points.len() * 12 + mesh.tris.len() * 12);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(mesh.points.len() as u32).to_le_bytes());
    out.extend_from_slice(&(mesh.tris.len() as u32).to_le_bytes());
    for point in &mesh.points {
        for c in point {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    for tri in 0..mesh.tris.len() {
        for point in mesh.tri_points(tri) {
            out.extend_from_slice(&point.to_le_bytes());
        }
    }
    out
}

pub fn decode(name: &str, bytes: &[u8]) -> Option<WorkMesh> {
    if bytes.len() < 16 || &bytes[..8] != MAGIC {
        return None;
    }
    let word = |at: usize| -> Option<[u8; 4]> { bytes.get(at..at + 4)?.try_into().ok() };
    let points = u32::from_le_bytes(word(8)?) as usize;
    let tris = u32::from_le_bytes(word(12)?) as usize;
    if bytes.len() != 16 + points * 12 + tris * 12 {
        return None;
    }
    let mut at = 16;
    let mut positions: Vec<V3> = Vec::with_capacity(points);
    for _ in 0..points {
        let mut p = [0.0f32; 3];
        for c in &mut p {
            *c = f32::from_le_bytes(word(at)?);
            at += 4;
        }
        positions.push(p);
    }
    let mut indices = Vec::with_capacity(tris * 3);
    for _ in 0..tris * 3 {
        let index = u32::from_le_bytes(word(at)?);
        if index as usize >= points {
            return None;
        }
        indices.push(index);
        at += 4;
    }
    let normals = vec![[0.0, 1.0, 0.0]; points];
    let uvs: Vec<V2> = vec![[0.0, 0.0]; points];
    let sections = [SectionRange {
        material: 0,
        first_index: 0,
        index_count: indices.len() as u32,
    }];
    Some(WorkMesh::from_arrays(
        name, &positions, &normals, &uvs, &indices, &sections,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cut::cut;
    use crate::math;
    use crate::mesh::shapes;
    use crate::paint::{plane_section, Plane, Stroke};
    use crate::uvgen::{generate, UvSettings};
    use std::sync::Arc;

    #[test]
    fn dump_round_trip_keeps_points_and_triangles() {
        let mesh = shapes::sphere(8, 12, 0.1);
        let back = decode("sphere", &encode(&mesh)).expect("valid dump");
        assert_eq!(back.points, mesh.points);
        assert_eq!(back.tris.len(), mesh.tris.len());
        for tri in 0..mesh.tris.len() {
            assert_eq!(back.tri_points(tri), mesh.tri_points(tri));
        }
        assert!(decode("x", b"garbage").is_none());
    }

    fn dump(name: &str) -> Option<WorkMesh> {
        let dir = std::env::var("SLB_DUMP_DIR").ok()?;
        let entry = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .find(|e| e.file_name().to_string_lossy().contains(name))?;
        decode(name, &std::fs::read(entry.path()).ok()?)
    }

    /// The standard test hides everything but the hook. Seen from the side of the fish,
    /// the hidden meshes lie between the camera and parts of the hook's seam; the tools
    /// must reach the hook all the same.
    #[test]
    #[ignore = "needs SLB_DUMP_DIR with a dump of Fish2_MP_ZB.fbx"]
    fn hidden_fish_does_not_shield_the_hook() {
        let names = ["Sphere069", "Remesh", "Line116", "Cylinder022"];
        let sources: Vec<WorkMesh> = names.iter().filter_map(|n| dump(n)).collect();
        if sources.len() != names.len() {
            eprintln!("dumps missing — skipped");
            return;
        }
        let mut picker = crate::paint::Picker::build(&sources, &mut |_| true).expect("picker");
        let hook = 2;
        let (min, max) = math::bounds(&sources[hook].points);
        let diagonal = math::distance(min, max);
        let offset = (min[2] + max[2]) * 0.5;
        let lines = plane_section(
            &sources[hook],
            hook as u32,
            &Plane::axis(2, offset),
            diagonal * 0.0025,
        );
        // Rays onto the seam from outside, along the surface normal.
        let on_other = |picker: &crate::paint::Picker| {
            lines
                .iter()
                .flatten()
                .filter(|point| {
                    let origin =
                        math::add(point.position, math::scale(point.normal, diagonal * 4.0));
                    let direction = math::scale(point.normal, -1.0);
                    picker
                        .raycast(&sources, origin, direction)
                        .is_some_and(|hit| hit.mesh as usize != hook)
                })
                .count()
        };
        let blocked = on_other(&picker);
        println!("seam points behind another mesh: {blocked}");
        assert!(blocked > 0, "the sample no longer shows the problem");
        picker.set_visible(|mesh| mesh == hook);
        assert_eq!(on_other(&picker), 0);
    }

    /// The user's standard test: fish sample, only the hook `Line116`, seam on the Z
    /// mirror plane through the middle of the mesh, then "UVs erzeugen" with the
    /// defaults (no automatic cuts).
    #[test]
    #[ignore = "needs SLB_DUMP_DIR with a dump of Fish2_MP_ZB.fbx"]
    fn hook_with_z_plane_seam() {
        let Some(mesh) = dump("Line116") else {
            eprintln!("no dump of Line116 found — skipped");
            return;
        };
        let (min, max) = math::bounds(&mesh.points);
        let diagonal = math::distance(min, max);
        let offset = (min[2] + max[2]) * 0.5;
        // As in the plugin: spacing from the brush width (1 % of the scene, here of
        // the mesh, which only changes how dense the stroke is sampled).
        let lines = plane_section(&mesh, 0, &Plane::axis(2, offset), diagonal * 0.0025);
        println!(
            "{} tris, {} seam lines, {} points",
            mesh.tris.len(),
            lines.len(),
            lines.iter().map(Vec::len).sum::<usize>()
        );
        let strokes: Vec<Arc<Stroke>> = lines
            .into_iter()
            .map(|points| Arc::new(Stroke { points }))
            .collect();
        let (cut_mesh, baked) = cut(&mesh, 0, &strokes, diagonal * 0.01);
        println!(
            "cut: {} tris, {} seam edges, {} gaps, {} open ends",
            cut_mesh.tris.len(),
            baked.edges.len(),
            baked.gaps,
            baked.open_ends
        );
        let off_plane = baked
            .edges
            .iter()
            .flat_map(|(a, b)| [*a, *b])
            .map(|p| (cut_mesh.points[p as usize][2] - offset).abs())
            .fold(0.0, f32::max);
        println!("largest distance of the seam from the plane: {off_plane}");
        let result = generate(
            &cut_mesh,
            &baked.edges,
            &UvSettings::default(),
            &mut |_, _| true,
        );
        match &result {
            Ok(uv) => println!("uv: {:?}", uv.report),
            Err(error) => println!("uv failed: {error:?}"),
        }
        assert_eq!((baked.gaps, baked.open_ends), (0, 0));
        // Crossings very close to a vertex use the vertex (no needle triangles), so the
        // seam may leave the plane by a small share of an edge length.
        assert!(off_plane < diagonal * 2e-4);
        let uv = result.expect("uv generation");
        assert_eq!(uv.report.charts, 2);
        assert_eq!(uv.report.auto_split, 0);

        // The reduction: a smooth seam must not hold the triangle count up.
        let target = 1700;
        let lod = crate::simplify::simplify(
            &uv.mesh,
            &crate::simplify::Settings {
                uv_border_tolerance: 2.0 / 2048.0,
                ..crate::simplify::Settings::default()
            },
            &[target],
            &mut |_| true,
        )
        .expect("not cancelled")
        .remove(0);
        let v = crate::validate::compare(&uv.mesh, &lod.mesh);
        let seam_edges = |mesh: &WorkMesh| {
            mesh.feature_edges(false)
                .iter()
                .filter(|e| e.kind & crate::mesh::SEAM != 0)
                .count()
        };
        println!(
            "lowpoly: {} tris (target {target}, stopped early: {}), seam edges {} -> {}, \
             seam deviation {}, uv border deviation {} px, problems {:?}",
            lod.mesh.tris.len(),
            lod.stopped_early,
            seam_edges(&uv.mesh),
            seam_edges(&lod.mesh),
            v.seams.deviation_max,
            v.uv_border_deviation * 2048.0,
            v.problems()
        );
        assert!(v.problems().is_empty());
        assert!(lod.mesh.tris.len() <= target + target / 10);

        // The same with the mirror: one island per side, welded along the plane.
        let plane = crate::mirror::MirrorPlane::new(2, offset, true, diagonal);
        println!(
            "asymmetry about the plane: {} (diagonal {diagonal})",
            crate::mirror::asymmetry(&uv.mesh, &plane)
        );
        let half = crate::mirror::half(&uv.mesh, &plane).expect("the plane cuts the hook");
        let low = crate::simplify::simplify(
            &half,
            &crate::simplify::Settings {
                uv_border_tolerance: 2.0 / 2048.0,
                ..crate::simplify::Settings::default()
            },
            &[target / 2],
            &mut |_| true,
        )
        .expect("not cancelled")
        .remove(0);
        let layout = crate::mirror::Layout::new(&half, 4.0 / 2048.0);
        let reference = crate::mirror::unfold(&half, &plane, Some(&layout)).expect("layout");
        let result = crate::mirror::unfold(&low.mesh, &plane, Some(&layout)).expect("layout");
        let v = crate::validate::compare(&reference, &result);
        let (surface_max, surface_rms) = crate::validate::surface_deviation(&uv.mesh, &result);
        println!(
            "mirrored: half {} tris -> lowpoly {} tris, islands {} -> {}, open edges {}, \
             seam deviation {}, uv border deviation {} px, surface max {surface_max} rms \
             {surface_rms}, problems {:?}",
            half.tris.len(),
            result.tris.len(),
            v.uv_before.islands,
            v.uv_after.islands,
            v.open_edges_after,
            v.seams.deviation_max,
            v.uv_border_deviation * 2048.0,
            v.problems()
        );
        assert_eq!(crate::validate::uv_state(&half).islands, 1);
        assert_eq!((v.uv_before.islands, v.uv_after.islands), (2, 2));
        assert!(v.problems().is_empty());
        assert_eq!(v.open_edges_after, 0);
        assert!(result.tris.len() <= target + target / 10);
    }
}
