//! FBX über ufbx. Die C-Bibliothek normalisiert beim Parsen bereits Achsen und
//! Einheiten (`target_axes`, `target_unit_meters`), sodass hier nur noch Geometrie
//! in Weltkoordinaten eingesammelt wird.

use std::collections::HashMap;

use glam::{Vec2, Vec3};

use super::{ImportError, RawMesh, RawScene, RawSection};
use crate::scene::MaterialId;

pub fn load(bytes: &[u8]) -> Result<RawScene, ImportError> {
    let opts = ufbx::LoadOpts {
        target_axes: ufbx::CoordinateAxes::right_handed_y_up(),
        target_unit_meters: 1.0,
        generate_missing_normals: true,
        // Wir prüfen Geometrie, keine Animation; eingebettete Texturen kommen in
        // Phase 6 gezielt, externe Dateien sollen den Import nie blockieren.
        ignore_animation: true,
        ignore_embedded: true,
        load_external_files: false,
        ..Default::default()
    };

    let scene =
        ufbx::load_memory(bytes, opts).map_err(|e| ImportError::Fbx(e.info().to_owned()))?;

    let mut materials = MaterialTable::default();
    let mut meshes = Vec::new();

    for node in scene.nodes.iter() {
        let Some(mesh) = node.mesh.as_ref() else {
            continue;
        };
        if mesh.num_triangles == 0 {
            continue;
        }

        // Materialien am Node überschreiben die am Mesh (Instanzen mit eigenem Look).
        let slots: &[ufbx::Ref<ufbx::Material>] = if node.materials.is_empty() {
            &mesh.materials
        } else {
            &node.materials
        };
        let slot_count = slots.len().max(1);

        // Ecken je Material-Slot einsammeln, damit jeder Abschnitt zusammenhängend ist.
        let mut per_slot: Vec<Vec<u32>> = vec![Vec::new(); slot_count];
        let mut flags_per_slot: Vec<Vec<u8>> = vec![Vec::new(); slot_count];
        let mut triangles = vec![0u32; mesh.max_face_triangles.max(1) * 3];
        let mut polygons = 0u32;
        for (face_index, face) in mesh.faces.iter().enumerate() {
            let count = mesh.triangulate_face(&mut triangles, *face) as usize;
            if count == 0 {
                continue;
            }
            polygons += 1;
            let slot = mesh
                .face_material
                .get(face_index)
                .map(|&m| m as usize)
                .unwrap_or(0)
                .min(slot_count - 1);
            per_slot[slot].extend_from_slice(&triangles[..count * 3]);
            for tri in triangles[..count * 3].chunks_exact(3) {
                flags_per_slot[slot].push(polygon_edge_mask(
                    face.index_begin,
                    face.num_indices,
                    [tri[0], tri[1], tri[2]],
                ));
            }
        }

        let world = &node.geometry_to_world;
        let normal_matrix = ufbx::matrix_for_normals(world);
        let has_normals = mesh.vertex_normal.exists;
        let has_uvs = mesh.vertex_uv.exists;

        let total: usize = per_slot.iter().map(Vec::len).sum();
        let mut positions = Vec::with_capacity(total);
        let mut normals = Vec::with_capacity(if has_normals { total } else { 0 });
        let mut uvs = Vec::with_capacity(if has_uvs { total } else { 0 });
        let mut sections = Vec::new();
        let mut edge_flags = Vec::with_capacity(total / 3);

        for (slot, corners) in per_slot.iter().enumerate() {
            if corners.is_empty() {
                continue;
            }
            edge_flags.extend_from_slice(&flags_per_slot[slot]);
            let material = match slots.get(slot) {
                Some(m) => materials.id_for(m),
                None => materials.default_id(),
            };
            sections.push(RawSection {
                material,
                first_corner: positions.len() as u32,
                corner_count: corners.len() as u32,
            });

            for &corner in corners {
                let corner = corner as usize;

                let p = vertex_vec3(&mesh.vertex_position, corner);
                positions.push(to_glam(ufbx::transform_position(world, p)));

                if has_normals {
                    let n = vertex_vec3(&mesh.vertex_normal, corner);
                    let n = to_glam(ufbx::transform_direction(&normal_matrix, n));
                    normals.push(n.normalize_or_zero());
                }
                if has_uvs {
                    let uv = mesh.vertex_uv.values[mesh.vertex_uv.indices[corner] as usize];
                    // FBX hat den UV-Ursprung unten links, glTF und wgpu oben links.
                    uvs.push(Vec2::new(uv.x as f32, 1.0 - uv.y as f32));
                }
            }
        }

        let mut name = node.element.name.to_string();
        if name.is_empty() {
            name = mesh.element.name.to_string();
        }
        if name.is_empty() {
            name = format!("Mesh {}", meshes.len());
        }

        meshes.push(RawMesh {
            name,
            positions,
            normals: has_normals.then_some(normals),
            uvs: has_uvs.then_some(uvs),
            sections,
            edge_flags,
            polygons,
        });
    }

    Ok(RawScene {
        meshes,
        materials: materials.names,
    })
}

fn vertex_vec3(attribute: &ufbx::VertexVec3, corner: usize) -> ufbx::Vec3 {
    attribute.values[attribute.indices[corner] as usize]
}

fn to_glam(v: ufbx::Vec3) -> Vec3 {
    Vec3::new(v.x as f32, v.y as f32, v.z as f32)
}

/// Sammelt Materialien szenenweit, damit dasselbe Material über mehrere Meshes
/// eine einzige Material-ID bekommt.
#[derive(Default)]
struct MaterialTable {
    names: Vec<String>,
    by_element: HashMap<u32, MaterialId>,
    default: Option<MaterialId>,
}

impl MaterialTable {
    fn id_for(&mut self, material: &ufbx::Material) -> MaterialId {
        let element_id = material.element.element_id;
        if let Some(&id) = self.by_element.get(&element_id) {
            return id;
        }
        let mut name = material.element.name.to_string();
        if name.is_empty() {
            name = format!("Material {}", self.names.len());
        }
        let id = MaterialId(self.names.len() as u32);
        self.names.push(name);
        self.by_element.insert(element_id, id);
        id
    }

    fn default_id(&mut self) -> MaterialId {
        *self.default.get_or_insert_with(|| {
            let id = MaterialId(self.names.len() as u32);
            self.names.push("Default".to_owned());
            id
        })
    }
}

/// Welche Kanten eines Dreiecks aus der Triangulierung eines Polygons echte
/// Polygonkanten sind: zwei Ecken sind im Polygon benachbart (auch über den Umlauf
/// hinweg), sonst ist die Kante eine Diagonale. Bit 0 = (a,b), Bit 1 = (b,c), Bit 2 = (c,a).
fn polygon_edge_mask(index_begin: u32, num_indices: u32, tri: [u32; 3]) -> u8 {
    if num_indices <= 3 {
        return 0b111;
    }
    let adjacent = |x: u32, y: u32| {
        let (x, y) = (x - index_begin, y - index_begin);
        let d = x.abs_diff(y);
        d == 1 || d == num_indices - 1
    };
    let mut mask = 0u8;
    if adjacent(tri[0], tri[1]) {
        mask |= 0b001;
    }
    if adjacent(tri[1], tri[2]) {
        mask |= 0b010;
    }
    if adjacent(tri[2], tri[0]) {
        mask |= 0b100;
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::polygon_edge_mask;

    #[test]
    fn quad_diagonal_is_not_a_polygon_edge() {
        // Quad mit den Ecken 10..14, trianguliert zu (10,11,12) und (10,12,13).
        assert_eq!(polygon_edge_mask(10, 4, [10, 11, 12]), 0b011);
        assert_eq!(polygon_edge_mask(10, 4, [10, 12, 13]), 0b110);
        // Dreiecke behalten alle Kanten.
        assert_eq!(polygon_edge_mask(0, 3, [0, 1, 2]), 0b111);
        // N-Gon: Fächer aus der ersten Ecke, nur Rand-Kanten zählen.
        assert_eq!(polygon_edge_mask(0, 6, [0, 2, 3]), 0b010);
        assert_eq!(polygon_edge_mask(0, 6, [0, 4, 5]), 0b110);
    }
}
