//! Prozedurale Testgeometrie. Startbar mit `meshinspector --test-scene`, dient als
//! Smoke-Test für den Renderer ohne Datei.

use super::{MaterialId, MaterialSlot, Mesh, MeshId, MeshSection, Scene};
use glam::{Vec2, Vec3, Vec4};

pub fn test_scene() -> Scene {
    let meshes = vec![
        plane(MeshId(0), "Ground", MaterialId(0), 3.0, Vec3::ZERO),
        cube(
            MeshId(1),
            "Cube",
            MaterialId(1),
            0.8,
            Vec3::new(-0.8, 0.4, 0.0),
        ),
        uv_sphere(
            MeshId(2),
            "Sphere",
            MaterialId(2),
            0.45,
            Vec3::new(0.7, 0.45, 0.0),
            48,
            24,
        ),
    ];
    let materials = vec![
        MaterialSlot::empty(MaterialId(0), "M_Ground"),
        MaterialSlot::empty(MaterialId(1), "M_Cube"),
        MaterialSlot::empty(MaterialId(2), "M_Sphere"),
    ];
    Scene::new(meshes, materials)
}

/// Baut ein Mesh mit einem einzigen Material-Abschnitt. Tangenten sind für die
/// Testgeometrie ein fester Platzhalter, sie trägt keine Normal Maps.
fn single_section_mesh(
    id: MeshId,
    name: &str,
    material: MaterialId,
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    indices: Vec<u32>,
) -> Mesh {
    let tangents = vec![Vec4::new(1.0, 0.0, 0.0, 1.0); positions.len()];
    let sections = vec![MeshSection {
        material,
        first_index: 0,
        index_count: indices.len() as u32,
    }];
    let tri_count = (indices.len() / 3) as u32;
    Mesh {
        id,
        name: name.to_owned(),
        positions,
        normals,
        tangents,
        uvs,
        indices,
        sections,
        edge_flags: vec![0b111; tri_count as usize],
        polygons: tri_count,
    }
}

/// Würfel mit harten Kanten: 24 Vertices, damit jede Seite ihre eigene Normale hat.
pub fn cube(id: MeshId, name: &str, material: MaterialId, size: f32, center: Vec3) -> Mesh {
    // Pro Seite: Normale und zwei Tangentialachsen mit u × v = n,
    // damit die Dreiecke von außen gesehen gegen den Uhrzeigersinn laufen.
    const FACES: [(Vec3, Vec3, Vec3); 6] = [
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ];
    let half = size * 0.5;

    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);

    for (n, u, v) in FACES {
        let base = positions.len() as u32;
        let face_center = center + n * half;
        positions.extend([
            face_center - u * half - v * half,
            face_center + u * half - v * half,
            face_center + u * half + v * half,
            face_center - u * half + v * half,
        ]);
        normals.extend([n; 4]);
        uvs.extend([
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(0.0, 1.0),
        ]);
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    single_section_mesh(id, name, material, positions, normals, uvs, indices)
}

pub fn uv_sphere(
    id: MeshId,
    name: &str,
    material: MaterialId,
    radius: f32,
    center: Vec3,
    segments: u32,
    rings: u32,
) -> Mesh {
    let segments = segments.max(3);
    let rings = rings.max(2);

    let vertex_count = ((segments + 1) * (rings + 1)) as usize;
    let mut positions = Vec::with_capacity(vertex_count);
    let mut normals = Vec::with_capacity(vertex_count);
    let mut uvs = Vec::with_capacity(vertex_count);

    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let phi = v * std::f32::consts::PI;
        let (sin_phi, cos_phi) = phi.sin_cos();
        for seg in 0..=segments {
            let u = seg as f32 / segments as f32;
            let theta = u * std::f32::consts::TAU;
            let (sin_theta, cos_theta) = theta.sin_cos();
            let n = Vec3::new(sin_phi * cos_theta, cos_phi, sin_phi * sin_theta);
            positions.push(center + n * radius);
            normals.push(n);
            uvs.push(Vec2::new(u, v));
        }
    }

    let mut indices = Vec::with_capacity((segments * rings * 6) as usize);
    let row = segments + 1;
    for ring in 0..rings {
        for seg in 0..segments {
            let a = ring * row + seg;
            let b = a + row;
            indices.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }

    single_section_mesh(id, name, material, positions, normals, uvs, indices)
}

/// Quadratische Bodenplatte in der XZ-Ebene, Normale nach +Y.
pub fn plane(id: MeshId, name: &str, material: MaterialId, size: f32, center: Vec3) -> Mesh {
    let half = size * 0.5;
    single_section_mesh(
        id,
        name,
        material,
        vec![
            center + Vec3::new(-half, 0.0, -half),
            center + Vec3::new(half, 0.0, -half),
            center + Vec3::new(half, 0.0, half),
            center + Vec3::new(-half, 0.0, half),
        ],
        vec![Vec3::Y; 4],
        vec![
            Vec2::new(0.0, 0.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(0.0, 1.0),
        ],
        vec![0, 2, 1, 0, 3, 2],
    )
}
