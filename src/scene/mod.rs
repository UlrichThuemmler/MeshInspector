//! Szenen-Datenmodell: das, was ein Importer liefert und der Renderer konsumiert.
//! Alle Daten liegen bereits normalisiert vor (Y-up, rechtshändig, Meter, UV-Ursprung
//! oben links wie in glTF und wgpu). Die Szene ist nach dem Import unveränderlich;
//! veränderlicher Zustand wie Texturzuweisungen lebt im Tab. Plugins verändern eine
//! Szene nie, sie liefern eine neue, die der Tab als Variante führt.

pub mod analysis;
pub mod import;
pub mod primitives;
pub mod tangents;

use glam::{Vec2, Vec3, Vec4};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MeshId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct MaterialId(pub u32);

/// Zusammenhängender Index-Bereich eines Meshes mit einem Material.
/// Ein Mesh mit mehreren Material-IDs besteht aus mehreren Abschnitten.
/// `repr(C)`: Plugins lesen die Abschnitte direkt als `MiSection` (gleiche drei `u32`,
/// geprüft in `plugin/host_api.rs`).
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct MeshSection {
    pub material: MaterialId,
    pub first_index: u32,
    pub index_count: u32,
}

#[derive(Clone)]
pub struct Mesh {
    pub id: MeshId,
    pub name: String,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// MikkTSpace-Tangenten, w = Vorzeichen der Bitangente.
    pub tangents: Vec<Vec4>,
    pub uvs: Vec<Vec2>,
    pub indices: Vec<u32>,
    pub sections: Vec<MeshSection>,
    /// Ein Byte pro Dreieck: Bit 0 = Kante (v0,v1), Bit 1 = (v1,v2), Bit 2 = (v2,v0) ist
    /// eine Kante des **Original-Polygons**; nicht gesetzt = Diagonale der Triangulierung.
    /// Formate ohne Polygone (glTF) setzen alle drei Bits.
    pub edge_flags: Vec<u8>,
    /// Anzahl der Polygone in der Quelldatei (Quads, N-Gons); ohne Polygon-Information
    /// gleich der Dreieckszahl.
    pub polygons: u32,
}

impl Mesh {
    pub fn tri_count(&self) -> u32 {
        (self.indices.len() / 3) as u32
    }

    pub fn vertex_count(&self) -> u32 {
        self.positions.len() as u32
    }

    pub fn bounds(&self) -> Aabb {
        self.positions
            .iter()
            .fold(Aabb::EMPTY, |b, p| b.including(*p))
    }
}

/// Eine Material-ID der Datei. Welche Texturen darauf liegen, weiß der Tab.
#[derive(Clone)]
pub struct MaterialSlot {
    pub id: MaterialId,
    pub name: String,
}

impl MaterialSlot {
    pub fn empty(id: MaterialId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const EMPTY: Self = Self {
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
    };

    pub fn is_empty(&self) -> bool {
        self.min.x > self.max.x
    }

    pub fn including(self, p: Vec3) -> Self {
        Self {
            min: self.min.min(p),
            max: self.max.max(p),
        }
    }

    pub fn union(self, other: Aabb) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    pub fn center(&self) -> Vec3 {
        if self.is_empty() {
            Vec3::ZERO
        } else {
            (self.min + self.max) * 0.5
        }
    }

    /// Radius der umschließenden Kugel — die Größe, auf die die Kamera framen muss.
    pub fn radius(&self) -> f32 {
        if self.is_empty() {
            1.0
        } else {
            (self.max - self.min).length() * 0.5
        }
    }
}

pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub materials: Vec<MaterialSlot>,
    pub bounds: Aabb,
    /// Mindestens ein Mesh hat UV-Koordinaten ungleich null. Einmal beim Erzeugen
    /// bestimmt (Import- bzw. Plugin-Thread), damit die Oberfläche nie pro Frame über
    /// alle Vertices laufen muss; entscheidet über den Reiter „UV-Space".
    pub has_uvs: bool,
}

impl Scene {
    pub fn new(meshes: Vec<Mesh>, materials: Vec<MaterialSlot>) -> Self {
        let bounds = meshes.iter().fold(Aabb::EMPTY, |b, m| b.union(m.bounds()));
        // Importer füllen fehlende UVs mit Nullen auf; `any` bricht beim ersten echten
        // Wert ab, eine Szene mit UVs kostet hier also praktisch nichts.
        let has_uvs = meshes
            .iter()
            .any(|m| m.uvs.iter().any(|uv| *uv != Vec2::ZERO));
        Self {
            meshes,
            materials,
            bounds,
            has_uvs,
        }
    }

    pub fn mesh(&self, id: MeshId) -> Option<&Mesh> {
        self.meshes.iter().find(|m| m.id == id)
    }

    pub fn stats(&self) -> SceneStats {
        SceneStats {
            meshes: self.meshes.len(),
            tris: self.meshes.iter().map(|m| m.tri_count() as u64).sum(),
            polygons: self.meshes.iter().map(|m| m.polygons as u64).sum(),
            vertices: self.meshes.iter().map(|m| m.vertex_count() as u64).sum(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SceneStats {
    pub meshes: usize,
    pub tris: u64,
    /// Polygone der Quelldatei; gleich `tris`, wenn die Datei nur Dreiecke kennt.
    pub polygons: u64,
    pub vertices: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_uvs_needs_one_coordinate_that_is_not_zero() {
        let scene = primitives::test_scene();
        assert!(scene.has_uvs);

        // Dieselbe Szene, wie sie ein Import ohne UV-Kanal liefert: alles null.
        let mut meshes = scene.meshes.clone();
        for mesh in &mut meshes {
            mesh.uvs.fill(Vec2::ZERO);
        }
        let blank = Scene::new(meshes.clone(), scene.materials.clone());
        assert!(!blank.has_uvs);

        // Ein einziges Mesh mit UVs genügt.
        meshes[1].uvs[0] = Vec2::new(0.25, 0.5);
        assert!(Scene::new(meshes, scene.materials.clone()).has_uvs);
        assert!(!Scene::new(Vec::new(), Vec::new()).has_uvs);
    }
}
