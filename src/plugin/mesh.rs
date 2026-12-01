//! Prüft Meshes, die ein Plugin liefert, und baut daraus ein `Mesh` wie der Import.
//! Ein Plugin ist fremder Code: Jeder Index, jede Größe und jeder Wert wird geprüft,
//! bevor er den Renderer erreicht — ein ungültiges Mesh ergibt eine Meldung, kein
//! Out-of-Bounds auf der GPU.

use glam::{Vec2, Vec3};

use super::abi::MiSection;
use crate::i18n::tr;
use crate::scene::import::{build_mesh, RawMesh, RawSection};
use crate::scene::{MaterialId, Mesh, MeshId};

/// Obergrenze je Mesh. Weit über allem, was hier geprüft wird, aber klein genug, dass
/// eine verrutschte Zahl aus einem Plugin nicht zu einer Gigabyte-Allokation wird.
const MAX_ELEMENTS: usize = 100_000_000;

/// Die Daten eines Plugin-Meshes als geborgte Slices (flache Float-Arrays wie in der ABI).
pub struct MeshInput<'a> {
    pub name: &'a str,
    /// 3 Floats je Vertex.
    pub positions: &'a [f32],
    /// 3 Floats je Vertex; `None` = flache Normalen je Dreieck.
    pub normals: Option<&'a [f32]>,
    /// 2 Floats je Vertex; `None` = alle null.
    pub uvs: Option<&'a [f32]>,
    pub indices: &'a [u32],
    /// `None` = ein Abschnitt mit Material 0.
    pub sections: Option<&'a [MiSection]>,
    /// 0 = Dreieckszahl.
    pub polygons: u32,
    /// Ein Byte je Dreieck; `None` = jede Kante ist Polygonkante.
    pub edge_flags: Option<&'a [u8]>,
}

/// Baut das Mesh über denselben Weg wie der Import (MikkTSpace, Verschweißen).
/// `material_count` ist die Zahl der Material-IDs der Szene.
pub fn build(input: &MeshInput<'_>, material_count: usize) -> Result<Mesh, String> {
    let vertex_count = input.positions.len() / 3;
    let index_count = input.indices.len();
    let tri_count = index_count / 3;

    let t = tr();
    if vertex_count == 0 || index_count == 0 {
        return Err(t.mesh_without_data.into());
    }
    if !input.positions.len().is_multiple_of(3) || !index_count.is_multiple_of(3) {
        return Err(t.mesh_not_multiple_of_three.into());
    }
    if vertex_count > MAX_ELEMENTS || index_count > MAX_ELEMENTS {
        return Err(t.mesh_too_large.into());
    }
    if let Some(bad) = input.indices.iter().find(|&&i| i as usize >= vertex_count) {
        return Err(t.index_out_of_range(*bad, vertex_count));
    }
    if input.normals.is_some_and(|n| n.len() != vertex_count * 3) {
        return Err(t.normals_mismatch.into());
    }
    if input.uvs.is_some_and(|uv| uv.len() != vertex_count * 2) {
        return Err(t.uvs_mismatch.into());
    }
    if input.edge_flags.is_some_and(|f| f.len() != tri_count) {
        return Err(t.edge_flags_mismatch.into());
    }
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    if !finite(input.positions)
        || !input.normals.is_none_or(finite)
        || !input.uvs.is_none_or(finite)
    {
        return Err(t.mesh_not_finite.into());
    }

    let sections = match input.sections {
        Some(sections) => check_sections(sections, index_count, material_count)?,
        None => vec![RawSection {
            material: MaterialId(0),
            first_corner: 0,
            corner_count: index_count as u32,
        }],
    };

    // Der Import arbeitet auf unindizierten Ecken; so laufen Tangenten und Verschweißen
    // für Plugin-Meshes durch exakt denselben Code.
    let vec3 =
        |values: &[f32], i: usize| Vec3::new(values[i * 3], values[i * 3 + 1], values[i * 3 + 2]);
    let corners = input.indices.iter().map(|&i| i as usize);
    let raw = RawMesh {
        name: input.name.to_owned(),
        positions: corners.clone().map(|i| vec3(input.positions, i)).collect(),
        normals: input
            .normals
            .map(|n| corners.clone().map(|i| vec3(n, i)).collect()),
        uvs: input.uvs.map(|uv| {
            corners
                .clone()
                .map(|i| Vec2::new(uv[i * 2], uv[i * 2 + 1]))
                .collect()
        }),
        sections,
        edge_flags: input
            .edge_flags
            .map(|flags| flags.iter().map(|f| f & 0b111).collect())
            .unwrap_or_else(|| vec![0b111; tri_count]),
        polygons: input.polygons,
    };
    // Die ID vergibt der Aufrufer, wenn die Szene zusammengesetzt wird.
    Ok(build_mesh(MeshId(0), raw))
}

/// Abschnitte müssen den Index-Bereich lückenlos und in Reihenfolge abdecken — der
/// Renderer zeichnet jeden Abschnitt als eigenen Draw-Call direkt aus diesen Zahlen.
fn check_sections(
    sections: &[MiSection],
    index_count: usize,
    material_count: usize,
) -> Result<Vec<RawSection>, String> {
    let t = tr();
    if sections.is_empty() {
        return Err(t.sections_empty.into());
    }
    let mut expected = 0u64;
    let mut out = Vec::with_capacity(sections.len());
    for section in sections {
        if section.first_index as u64 != expected
            || section.index_count == 0
            || !section.index_count.is_multiple_of(3)
        {
            return Err(t.sections_layout.into());
        }
        // Szenen ohne Materialliste (Testszene) kennen nur Material 0.
        if section.material as usize >= material_count.max(1) {
            return Err(t.material_missing(section.material, material_count));
        }
        expected += section.index_count as u64;
        out.push(RawSection {
            material: MaterialId(section.material),
            first_corner: section.first_index,
            corner_count: section.index_count,
        });
    }
    if expected != index_count as u64 {
        return Err(t.sections_incomplete.into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUAD_POSITIONS: [f32; 12] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0];
    const QUAD_INDICES: [u32; 6] = [0, 2, 1, 0, 3, 2];

    fn quad() -> MeshInput<'static> {
        MeshInput {
            name: "quad",
            positions: &QUAD_POSITIONS,
            normals: None,
            uvs: None,
            indices: &QUAD_INDICES,
            sections: None,
            polygons: 0,
            edge_flags: None,
        }
    }

    #[test]
    fn minimal_mesh_gets_normals_tangents_and_one_section() {
        let mesh = build(&quad(), 1).unwrap();
        assert_eq!(mesh.tri_count(), 2);
        assert_eq!(mesh.polygons, 2);
        assert_eq!(mesh.sections.len(), 1);
        assert_eq!(mesh.sections[0].index_count, 6);
        assert_eq!(mesh.normals.len(), mesh.positions.len());
        assert_eq!(mesh.tangents.len(), mesh.positions.len());
        assert_eq!(mesh.edge_flags, vec![0b111, 0b111]);
        assert!(mesh.normals.iter().all(|n| (n.y - 1.0).abs() < 1e-5));
    }

    #[test]
    fn polygon_information_survives() {
        let flags = [0b011, 0b110];
        let mesh = build(
            &MeshInput {
                polygons: 1,
                edge_flags: Some(&flags),
                ..quad()
            },
            1,
        )
        .unwrap();
        assert_eq!(mesh.polygons, 1);
        assert_eq!(mesh.edge_flags, flags);
    }

    #[test]
    fn rejects_out_of_range_index_and_nan() {
        let bad_indices = [0, 1, 4];
        assert!(build(
            &MeshInput {
                indices: &bad_indices,
                ..quad()
            },
            1
        )
        .is_err());

        let mut positions = QUAD_POSITIONS;
        positions[4] = f32::NAN;
        assert!(build(
            &MeshInput {
                positions: &positions,
                ..quad()
            },
            1
        )
        .is_err());
    }

    #[test]
    fn rejects_mismatched_attribute_lengths() {
        let short = [0.0_f32; 6];
        assert!(build(
            &MeshInput {
                normals: Some(&short),
                ..quad()
            },
            1
        )
        .is_err());
        assert!(build(
            &MeshInput {
                uvs: Some(&short),
                ..quad()
            },
            1
        )
        .is_err());
        assert!(build(
            &MeshInput {
                edge_flags: Some(&[0b111]),
                ..quad()
            },
            1
        )
        .is_err());
    }

    #[test]
    fn sections_must_tile_the_index_range_and_name_real_materials() {
        let section = |material, first_index, index_count| MiSection {
            material,
            first_index,
            index_count,
        };
        let with = |sections: &[MiSection], materials| {
            build(
                &MeshInput {
                    sections: Some(sections),
                    ..quad()
                },
                materials,
            )
        };
        assert_eq!(
            with(&[section(0, 0, 3), section(1, 3, 3)], 2)
                .unwrap()
                .sections
                .len(),
            2
        );
        assert!(with(&[section(0, 0, 3)], 2).is_err(), "Lücke am Ende");
        assert!(
            with(&[section(0, 3, 3), section(0, 0, 3)], 2).is_err(),
            "Reihenfolge"
        );
        assert!(
            with(&[section(0, 0, 4), section(0, 4, 2)], 2).is_err(),
            "kein Dreieck"
        );
        assert!(with(&[section(2, 0, 6)], 2).is_err(), "Material fehlt");
        assert!(with(&[], 2).is_err());
    }
}
