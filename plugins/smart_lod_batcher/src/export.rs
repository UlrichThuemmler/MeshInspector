//! Writes the generated meshes as ASCII FBX 7.4 or Wavefront OBJ — both import as
//! static meshes in Unreal. The FBX follows the layout of an ASCII export of 3ds Max
//! (sections, layer elements, connections), reduced to what a static mesh needs. Coordinates are the host's (Y-up, right-handed, meters);
//! the FBX states that in its global settings so importers convert units themselves.
//! UVs are flipped back to the bottom-left origin both formats use.

use std::fmt::Write as _;

use crate::mesh::WorkMesh;

/// Materials a mesh uses, in order of first use, and the local index per triangle.
fn local_materials(mesh: &WorkMesh) -> (Vec<u32>, Vec<u32>) {
    let mut used: Vec<u32> = Vec::new();
    let per_tri = mesh
        .tri_material
        .iter()
        .map(|material| match used.iter().position(|m| m == material) {
            Some(index) => index as u32,
            None => {
                used.push(*material);
                (used.len() - 1) as u32
            }
        })
        .collect();
    (used, per_tri)
}

fn material_name(names: &[String], id: u32) -> String {
    let name = names
        .get(id as usize)
        .map(String::as_str)
        .filter(|n| !n.trim().is_empty())
        .map_or_else(|| format!("Material_{id}"), str::to_owned);
    sanitize(&name)
}

/// Names end up inside quotes (FBX) or as bare tokens (OBJ); keep them harmless.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "Mesh".to_owned()
    } else {
        cleaned
    }
}

fn write_array<T: std::fmt::Display>(out: &mut String, indent: &str, name: &str, values: &[T]) {
    let _ = writeln!(out, "{indent}{name}: *{} {{", values.len());
    let _ = write!(out, "{indent}\ta: ");
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
            // Long lines are legal, but keep them readable in a text editor.
            if i % 64 == 0 {
                out.push('\n');
            }
        }
        let _ = write!(out, "{value}");
    }
    let _ = writeln!(out, "\n{indent}}}");
}

/// All `meshes` in one ASCII FBX document.
pub fn fbx(meshes: &[&WorkMesh], material_names: &[String]) -> String {
    let mut out = String::new();
    out.push_str(
        "; FBX 7.4.0 project file\n\
         ; Written by MeshInspector SmartLodBatcher\n\
         FBXHeaderExtension:  {\n\
         \tFBXHeaderVersion: 1003\n\
         \tFBXVersion: 7400\n\
         \tCreator: \"MeshInspector SmartLodBatcher\"\n\
         }\n\
         GlobalSettings:  {\n\
         \tVersion: 1000\n\
         \tProperties70:  {\n\
         \t\tP: \"UpAxis\", \"int\", \"Integer\", \"\",1\n\
         \t\tP: \"UpAxisSign\", \"int\", \"Integer\", \"\",1\n\
         \t\tP: \"FrontAxis\", \"int\", \"Integer\", \"\",2\n\
         \t\tP: \"FrontAxisSign\", \"int\", \"Integer\", \"\",1\n\
         \t\tP: \"CoordAxis\", \"int\", \"Integer\", \"\",0\n\
         \t\tP: \"CoordAxisSign\", \"int\", \"Integer\", \"\",1\n\
         \t\tP: \"OriginalUpAxis\", \"int\", \"Integer\", \"\",1\n\
         \t\tP: \"OriginalUpAxisSign\", \"int\", \"Integer\", \"\",1\n\
         \t\tP: \"UnitScaleFactor\", \"double\", \"Number\", \"\",100\n\
         \t\tP: \"OriginalUnitScaleFactor\", \"double\", \"Number\", \"\",100\n\
         \t}\n\
         }\n\
         Documents:  {\n\
         \tCount: 1\n\
         \tDocument: 9000000, \"\", \"Scene\" {\n\
         \t\tProperties70:  {\n\
         \t\t\tP: \"SourceObject\", \"object\", \"\", \"\"\n\
         \t\t\tP: \"ActiveAnimStackName\", \"KString\", \"\", \"\", \"\"\n\
         \t\t}\n\
         \t\tRootNode: 0\n\
         \t}\n\
         }\n\
         References:  {\n\
         }\n",
    );

    // Materials are shared between meshes: one FBX material per scene material in use.
    let mut scene_materials: Vec<u32> = Vec::new();
    let locals: Vec<(Vec<u32>, Vec<u32>)> = meshes.iter().map(|m| local_materials(m)).collect();
    for (used, _) in &locals {
        for material in used {
            if !scene_materials.contains(material) {
                scene_materials.push(*material);
            }
        }
    }
    let geometry_id = |i: usize| 1_000_000 + i as u64;
    let model_id = |i: usize| 2_000_000 + i as u64;
    let material_id = |material: u32| 3_000_000 + u64::from(material);

    let _ = write!(
        out,
        "Definitions:  {{\n\tVersion: 100\n\tCount: {}\n\
         \tObjectType: \"GlobalSettings\" {{\n\t\tCount: 1\n\t}}\n\
         \tObjectType: \"Model\" {{\n\t\tCount: {}\n\t}}\n\
         \tObjectType: \"Geometry\" {{\n\t\tCount: {}\n\t}}\n\
         \tObjectType: \"Material\" {{\n\t\tCount: {}\n\t}}\n}}\n",
        1 + meshes.len() * 2 + scene_materials.len(),
        meshes.len(),
        meshes.len(),
        scene_materials.len()
    );

    out.push_str("Objects:  {\n");
    for (i, mesh) in meshes.iter().enumerate() {
        let name = sanitize(&mesh.name);
        let _ = writeln!(
            out,
            "\tGeometry: {}, \"Geometry::{name}\", \"Mesh\" {{",
            geometry_id(i)
        );
        let vertices: Vec<f32> = mesh.points.iter().flatten().copied().collect();
        write_array(&mut out, "\t\t", "Vertices", &vertices);
        let mut polygons: Vec<i64> = Vec::with_capacity(mesh.tris.len() * 3);
        let mut normals: Vec<f32> = Vec::with_capacity(mesh.tris.len() * 9);
        let mut uv_index: Vec<u32> = Vec::with_capacity(mesh.tris.len() * 3);
        for tri in &mesh.tris {
            for (corner, wedge) in tri.iter().enumerate() {
                let point = i64::from(mesh.wedge_point[*wedge as usize]);
                // The last index of a polygon is stored bitwise negated.
                polygons.push(if corner == 2 { -point - 1 } else { point });
                normals.extend_from_slice(&mesh.wedge_normal[*wedge as usize]);
                uv_index.push(*wedge);
            }
        }
        write_array(&mut out, "\t\t", "PolygonVertexIndex", &polygons);
        out.push_str("\t\tGeometryVersion: 124\n");
        out.push_str(
            "\t\tLayerElementNormal: 0 {\n\t\t\tVersion: 101\n\t\t\tName: \"\"\n\
             \t\t\tMappingInformationType: \"ByPolygonVertex\"\n\
             \t\t\tReferenceInformationType: \"Direct\"\n",
        );
        write_array(&mut out, "\t\t\t", "Normals", &normals);
        out.push_str("\t\t}\n");
        if mesh.has_uv {
            let uvs: Vec<f32> = mesh
                .wedge_uv
                .iter()
                .flat_map(|uv| [uv[0], 1.0 - uv[1]])
                .collect();
            out.push_str(
                "\t\tLayerElementUV: 0 {\n\t\t\tVersion: 101\n\t\t\tName: \"UVMap\"\n\
                 \t\t\tMappingInformationType: \"ByPolygonVertex\"\n\
                 \t\t\tReferenceInformationType: \"IndexToDirect\"\n",
            );
            write_array(&mut out, "\t\t\t", "UV", &uvs);
            write_array(&mut out, "\t\t\t", "UVIndex", &uv_index);
            out.push_str("\t\t}\n");
        }
        out.push_str(
            "\t\tLayerElementMaterial: 0 {\n\t\t\tVersion: 101\n\t\t\tName: \"\"\n\
             \t\t\tMappingInformationType: \"ByPolygon\"\n\
             \t\t\tReferenceInformationType: \"IndexToDirect\"\n",
        );
        write_array(&mut out, "\t\t\t", "Materials", &locals[i].1);
        out.push_str("\t\t}\n");
        out.push_str(
            "\t\tLayer: 0 {\n\t\t\tVersion: 100\n\
             \t\t\tLayerElement:  {\n\t\t\t\tType: \"LayerElementNormal\"\n\t\t\t\tTypedIndex: 0\n\t\t\t}\n\
             \t\t\tLayerElement:  {\n\t\t\t\tType: \"LayerElementMaterial\"\n\t\t\t\tTypedIndex: 0\n\t\t\t}\n",
        );
        if mesh.has_uv {
            out.push_str(
                "\t\t\tLayerElement:  {\n\t\t\t\tType: \"LayerElementUV\"\n\t\t\t\tTypedIndex: 0\n\t\t\t}\n",
            );
        }
        out.push_str("\t\t}\n\t}\n");
        // `DefaultAttributeIndex` tells the FBX SDK which of the node's attributes is
        // the one it shows — the geometry connected below. Without it the SDK (3ds Max,
        // checked with 2026) reads the node as an empty one and the mesh arrives as a
        // dummy; Blender and ufbx take the connection alone.
        let _ = write!(
            out,
            "\tModel: {}, \"Model::{name}\", \"Mesh\" {{\n\t\tVersion: 232\n\
             \t\tProperties70:  {{\n\
             \t\t\tP: \"InheritType\", \"enum\", \"\", \"\",1\n\
             \t\t\tP: \"DefaultAttributeIndex\", \"int\", \"Integer\", \"\",0\n\
             \t\t}}\n\t\tShading: T\n\t\tCulling: \"CullingOff\"\n\t}}\n",
            model_id(i)
        );
    }
    for material in &scene_materials {
        let _ = write!(
            out,
            "\tMaterial: {}, \"Material::{}\", \"\" {{\n\t\tVersion: 102\n\
             \t\tShadingModel: \"lambert\"\n\t\tMultiLayer: 0\n\
             \t\tProperties70:  {{\n\
             \t\t\tP: \"DiffuseColor\", \"Color\", \"\", \"A\",0.8,0.8,0.8\n\t\t}}\n\t}}\n",
            material_id(*material),
            material_name(material_names, *material)
        );
    }
    out.push_str("}\nConnections:  {\n");
    for (i, _) in meshes.iter().enumerate() {
        let _ = writeln!(out, "\tC: \"OO\",{},0", model_id(i));
        let _ = writeln!(out, "\tC: \"OO\",{},{}", geometry_id(i), model_id(i));
        // The order of these connections is what the material indices refer to.
        for material in &locals[i].0 {
            let _ = writeln!(
                out,
                "\tC: \"OO\",{},{}",
                material_id(*material),
                model_id(i)
            );
        }
    }
    out.push_str("}\n");
    out
}

/// All `meshes` in one OBJ document, one object per mesh, one group per material.
pub fn obj(meshes: &[&WorkMesh], material_names: &[String]) -> String {
    let mut out = String::from("# MeshInspector SmartLodBatcher\n# Y-up, right-handed, meters\n");
    let (mut point_base, mut wedge_base) = (1usize, 1usize);
    for mesh in meshes {
        let _ = writeln!(out, "o {}", sanitize(&mesh.name));
        for p in &mesh.points {
            let _ = writeln!(out, "v {} {} {}", p[0], p[1], p[2]);
        }
        for uv in &mesh.wedge_uv {
            let _ = writeln!(out, "vt {} {}", uv[0], 1.0 - uv[1]);
        }
        for n in &mesh.wedge_normal {
            let _ = writeln!(out, "vn {} {} {}", n[0], n[1], n[2]);
        }
        let (used, per_tri) = local_materials(mesh);
        for (local, material) in used.iter().enumerate() {
            let _ = writeln!(out, "usemtl {}", material_name(material_names, *material));
            for (tri, wedges) in mesh.tris.iter().enumerate() {
                if per_tri[tri] as usize != local {
                    continue;
                }
                out.push('f');
                for wedge in wedges {
                    let point = mesh.wedge_point[*wedge as usize] as usize + point_base;
                    let attribute = *wedge as usize + wedge_base;
                    let _ = write!(out, " {point}/{attribute}/{attribute}");
                }
                out.push('\n');
            }
        }
        point_base += mesh.points.len();
        wedge_base += mesh.wedge_point.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;

    #[test]
    fn obj_lists_every_face_once_with_valid_indices() {
        let mesh = shapes::seamed_grid(3, true);
        let names = vec!["Stein".to_owned(), "Moos grün".to_owned()];
        let text = obj(&[&mesh, &mesh], &names);
        let count = |prefix: &str| text.lines().filter(|l| l.starts_with(prefix)).count();
        assert_eq!(count("v "), mesh.points.len() * 2);
        assert_eq!(count("vt "), mesh.wedge_uv.len() * 2);
        assert_eq!(count("f "), mesh.tris.len() * 2);
        assert_eq!(count("usemtl "), 4);
        assert!(text.contains("usemtl Moos_gr_n") || text.contains("usemtl Moos_grün"));
        let max_point = text
            .lines()
            .filter(|l| l.starts_with("f "))
            .flat_map(|l| l.split_whitespace().skip(1))
            .map(|corner| corner.split('/').next().unwrap().parse::<usize>().unwrap())
            .max()
            .unwrap();
        assert_eq!(max_point, mesh.points.len() * 2);
    }

    #[test]
    fn fbx_has_matching_array_lengths() {
        let mesh = shapes::seamed_grid(3, true);
        let text = fbx(&[&mesh], &["A".to_owned(), "B".to_owned()]);
        let tris = mesh.tris.len();
        assert!(text.contains(&format!("Vertices: *{} {{", mesh.points.len() * 3)));
        assert!(text.contains(&format!("PolygonVertexIndex: *{} {{", tris * 3)));
        assert!(text.contains(&format!("Normals: *{} {{", tris * 9)));
        assert!(text.contains(&format!("UVIndex: *{} {{", tris * 3)));
        assert!(text.contains(&format!("Materials: *{tris} {{")));
        assert!(text.contains("\"Material::A\"") && text.contains("\"Material::B\""));
        // Every third polygon index closes a triangle and is therefore negative.
        let start = text.find("PolygonVertexIndex").unwrap();
        let body = &text[start..];
        let line = body
            .lines()
            .nth(1)
            .unwrap()
            .trim_start_matches("\ta: ")
            .trim();
        let first: Vec<i64> = line
            .trim_start_matches("a: ")
            .split(',')
            .take(3)
            .map(|v| v.trim().parse().unwrap())
            .collect();
        assert!(first[0] >= 0 && first[1] >= 0 && first[2] < 0);
    }

    /// The value of the first `key value` line after `from`.
    fn field(text: &str, from: usize, key: &str) -> String {
        text[from..]
            .lines()
            .find_map(|line| line.trim().strip_prefix(key))
            .map(|value| value.trim().to_owned())
            .unwrap_or_default()
    }

    /// Point 4 of the user's list: 3ds Max showed a dummy instead of the mesh. What
    /// its importer needs is checked here as structure; the import itself was checked
    /// in 3ds Max 2026.
    #[test]
    fn fbx_has_the_structure_the_fbx_sdk_expects() {
        let mesh = shapes::seamed_grid(3, true);
        let text = fbx(&[&mesh, &mesh], &["A".to_owned(), "B".to_owned()]);
        // Sections in the order the SDK writes them.
        let sections = [
            "FBXHeaderExtension:",
            "GlobalSettings:",
            "Documents:",
            "References:",
            "Definitions:",
            "Objects:",
            "Connections:",
        ];
        let at: Vec<usize> = sections
            .iter()
            .map(|name| {
                text.lines()
                    .position(|line| line.starts_with(name))
                    .unwrap_or_else(|| panic!("{name} missing"))
            })
            .collect();
        assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{at:?}");
        assert_eq!(text.matches('{').count(), text.matches('}').count());

        // Every model names its geometry as its default attribute — without this
        // property 3ds Max imports a dummy.
        let models: Vec<usize> = text.match_indices("\tModel: ").map(|m| m.0).collect();
        assert_eq!(models.len(), 2);
        for start in &models {
            let end = start + text[*start..].find("\n\t}\n").unwrap();
            let model = &text[*start..end];
            assert!(model.contains("\"Mesh\" {"));
            assert!(model.contains("P: \"DefaultAttributeIndex\", \"int\", \"Integer\", \"\",0"));
        }

        // The definitions count what the objects section holds.
        let definitions = text.find("Definitions:").unwrap();
        assert_eq!(field(&text, definitions, "Count:"), "7");
        for (kind, count) in [("Model", 2), ("Geometry", 2), ("Material", 2)] {
            let entry = text.find(&format!("ObjectType: \"{kind}\"")).unwrap();
            assert_eq!(field(&text, entry, "Count:"), count.to_string());
            assert_eq!(text.matches(&format!("\t{kind}: ")).count(), count);
        }

        // Connections: every model to the root, its geometry and its materials to it,
        // the materials in the order the material indices count them.
        let connections: Vec<Vec<u64>> = text[text.find("Connections:").unwrap()..]
            .lines()
            .filter_map(|line| line.trim().strip_prefix("C: \"OO\","))
            .map(|ids| ids.split(',').map(|id| id.parse().unwrap()).collect())
            .collect();
        assert_eq!(connections.len(), 2 * 4);
        for (i, model) in [2_000_000u64, 2_000_001].into_iter().enumerate() {
            let own = &connections[i * 4..i * 4 + 4];
            assert_eq!(own[0], [model, 0]);
            assert_eq!(own[1], [1_000_000 + i as u64, model]);
            assert_eq!(own[2], [3_000_000, model]);
            assert_eq!(own[3], [3_000_001, model]);
        }

        // Layer elements: normals and UVs per polygon vertex, materials per polygon,
        // and all three listed in the layer.
        let geometry = text.find("\tGeometry: ").unwrap();
        for (element, mapping, reference) in [
            ("LayerElementNormal: 0", "ByPolygonVertex", "Direct"),
            ("LayerElementUV: 0", "ByPolygonVertex", "IndexToDirect"),
            ("LayerElementMaterial: 0", "ByPolygon", "IndexToDirect"),
        ] {
            let start = geometry + text[geometry..].find(element).unwrap();
            assert_eq!(
                field(&text, start, "MappingInformationType:"),
                format!("\"{mapping}\"")
            );
            assert_eq!(
                field(&text, start, "ReferenceInformationType:"),
                format!("\"{reference}\"")
            );
            let name = element.trim_end_matches(": 0");
            assert!(text.contains(&format!("Type: \"{name}\"")));
        }
        // Both materials are used: the indices are local to the mesh, 0 and 1.
        let materials = geometry + text[geometry..].find("Materials: *").unwrap();
        let values = field(&text, materials, "a:");
        assert!(
            values.starts_with("0,") && values.ends_with(",1"),
            "{values}"
        );
    }

    /// Development aid: with SLB_EXPORT_DIR set, writes a two-material mesh as FBX and
    /// OBJ there, for import tests in 3ds Max and Blender.
    #[test]
    #[ignore = "writes files; needs SLB_EXPORT_DIR"]
    fn write_sample_exports() {
        let Ok(dir) = std::env::var("SLB_EXPORT_DIR") else {
            return;
        };
        let mesh = shapes::seamed_grid(8, true);
        let names = vec!["Stein".to_owned(), "Moos".to_owned()];
        let dir = std::path::Path::new(&dir);
        std::fs::write(dir.join("two_materials.fbx"), fbx(&[&mesh], &names)).unwrap();
        std::fs::write(dir.join("two_materials.obj"), obj(&[&mesh], &names)).unwrap();
    }
}
