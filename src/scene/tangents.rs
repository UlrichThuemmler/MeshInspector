//! MikkTSpace-Tangenten, berechnet auf unindizierten Dreiecks-Ecken.
//!
//! Die Berechnung läuft vor dem Verschweißen der Vertices. So kann das Verschweißen die
//! Tangente in den Schlüssel aufnehmen und Ecken mit abweichender Tangente getrennt
//! lassen — genau das, was MikkTSpace für deckungsgleiche Ergebnisse mit den Engines
//! und Bakern verlangt.

use glam::{Vec2, Vec3, Vec4};

struct Corners<'a> {
    positions: &'a [Vec3],
    normals: &'a [Vec3],
    uvs: &'a [Vec2],
    tangents: &'a mut [Vec4],
}

impl mikktspace::Geometry for Corners<'_> {
    fn num_faces(&self) -> usize {
        self.positions.len() / 3
    }

    fn num_vertices_of_face(&self, _face: usize) -> usize {
        3
    }

    fn position(&self, face: usize, vert: usize) -> [f32; 3] {
        self.positions[face * 3 + vert].to_array()
    }

    fn normal(&self, face: usize, vert: usize) -> [f32; 3] {
        self.normals[face * 3 + vert].to_array()
    }

    fn tex_coord(&self, face: usize, vert: usize) -> [f32; 2] {
        self.uvs[face * 3 + vert].to_array()
    }

    fn set_tangent(
        &mut self,
        tangent: [f32; 3],
        _bi_tangent: [f32; 3],
        _f_mag_s: f32,
        _f_mag_t: f32,
        bi_tangent_preserves_orientation: bool,
        face: usize,
        vert: usize,
    ) {
        // Vorzeichenkonvention wie glTF: Bitangente = cross(n, t) * w.
        let w = if bi_tangent_preserves_orientation {
            1.0
        } else {
            -1.0
        };
        self.tangents[face * 3 + vert] = Vec4::new(tangent[0], tangent[1], tangent[2], w);
    }
}

/// Erzeugt pro Ecke eine Tangente. Die drei Slices müssen gleich lang und ein
/// Vielfaches von 3 sein. Schlägt MikkTSpace fehl (degenerierte UVs), bleibt ein
/// neutraler Platzhalter stehen statt Müll.
pub fn generate(positions: &[Vec3], normals: &[Vec3], uvs: &[Vec2]) -> Vec<Vec4> {
    let mut tangents = vec![Vec4::new(1.0, 0.0, 0.0, 1.0); positions.len()];
    if positions.is_empty() {
        return tangents;
    }

    let ok = mikktspace::generate_tangents(&mut Corners {
        positions,
        normals,
        uvs,
        tangents: &mut tangents,
    });
    if !ok {
        log::warn!("MikkTSpace konnte für ein Mesh keine Tangenten erzeugen");
    }
    tangents
}
