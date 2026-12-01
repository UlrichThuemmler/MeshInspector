//! glTF 2.0 und GLB. Die Buffer werden selbst aufgelöst (BIN-Chunk, externe .bin,
//! data-URIs), damit die `image`-Dekodierung des gltf-Crates nicht mitläuft — Texturen
//! kommen in Phase 6 über unseren eigenen Pfad.

use std::path::Path;

use base64::Engine as _;
use glam::{Mat3, Mat4, Vec2, Vec3};

use super::{percent_decode, ImportError, RawMesh, RawScene, RawSection};
use crate::scene::MaterialId;

pub fn load(bytes: &[u8], path: &Path) -> Result<RawScene, ImportError> {
    let mut document =
        gltf::Gltf::from_slice(bytes).map_err(|e| ImportError::Gltf(e.to_string()))?;
    let blob = document.blob.take();
    let buffers = load_buffers(&document, blob, path.parent())?;

    let mut materials: Vec<String> = document
        .materials()
        .enumerate()
        .map(|(i, m)| {
            m.name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Material {i}"))
        })
        .collect();
    let mut default_material = None;

    let mut ctx = Context {
        buffers: &buffers,
        meshes: Vec::new(),
        default_material: &mut default_material,
        materials: &mut materials,
    };

    // Die Default-Szene, sonst alle: eine Datei ohne Szenen-Angabe soll trotzdem
    // etwas zeigen.
    let scenes: Vec<gltf::Scene> = match document.default_scene() {
        Some(scene) => vec![scene],
        None => document.scenes().collect(),
    };
    for scene in scenes {
        for node in scene.nodes() {
            ctx.visit(node, Mat4::IDENTITY)?;
        }
    }

    Ok(RawScene {
        meshes: ctx.meshes,
        materials,
    })
}

struct Context<'a> {
    buffers: &'a [Vec<u8>],
    meshes: Vec<RawMesh>,
    default_material: &'a mut Option<MaterialId>,
    materials: &'a mut Vec<String>,
}

impl Context<'_> {
    fn visit(&mut self, node: gltf::Node, parent: Mat4) -> Result<(), ImportError> {
        let local = Mat4::from_cols_array_2d(&node.transform().matrix());
        let world = parent * local;

        if let Some(mesh) = node.mesh() {
            let name = node
                .name()
                .or(mesh.name())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Mesh {}", self.meshes.len()));
            if let Some(raw) = self.build_mesh(&mesh, world, name)? {
                self.meshes.push(raw);
            }
        }

        for child in node.children() {
            self.visit(child, world)?;
        }
        Ok(())
    }

    fn build_mesh(
        &mut self,
        mesh: &gltf::Mesh,
        world: Mat4,
        name: String,
    ) -> Result<Option<RawMesh>, ImportError> {
        let normal_matrix = Mat3::from_mat4(world).inverse().transpose();

        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut sections = Vec::new();

        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                log::warn!(
                    "{name}: Primitive mit Modus {:?} übersprungen, nur Dreieckslisten werden unterstützt",
                    primitive.mode()
                );
                continue;
            }

            let reader =
                primitive.reader(|buffer| self.buffers.get(buffer.index()).map(Vec::as_slice));
            let Some(source_positions) = reader.read_positions() else {
                continue;
            };
            let source_positions: Vec<[f32; 3]> = source_positions.collect();
            let source_normals: Option<Vec<[f32; 3]>> =
                reader.read_normals().map(Iterator::collect);
            let source_uvs: Option<Vec<[f32; 2]>> =
                reader.read_tex_coords(0).map(|t| t.into_f32().collect());
            let indices: Vec<u32> = match reader.read_indices() {
                Some(indices) => indices.into_u32().collect(),
                None => (0..source_positions.len() as u32).collect(),
            };

            let vertex_count = source_positions.len();
            if indices.iter().any(|&i| i as usize >= vertex_count) {
                return Err(ImportError::GltfIndexOutOfRange(name.to_string()));
            }
            let triangle_indices = &indices[..indices.len() - indices.len() % 3];
            if triangle_indices.is_empty() {
                continue;
            }

            let material = match primitive.material().index() {
                Some(index) => MaterialId(index as u32),
                None => self.default_material(),
            };
            sections.push(RawSection {
                material,
                first_corner: positions.len() as u32,
                corner_count: triangle_indices.len() as u32,
            });

            let first = positions.len();
            for &i in triangle_indices {
                let i = i as usize;
                positions.push(world.transform_point3(Vec3::from(source_positions[i])));
                uvs.push(
                    source_uvs
                        .as_ref()
                        .map(|uv| Vec2::from(uv[i]))
                        .unwrap_or(Vec2::ZERO),
                );
                match &source_normals {
                    Some(n) => normals.push((normal_matrix * Vec3::from(n[i])).normalize_or_zero()),
                    None => normals.push(Vec3::ZERO),
                }
            }

            // Ohne Normalen im Primitive: flache Normalen aus den Ecken.
            if source_normals.is_none() {
                for tri in positions[first..].chunks_exact(3).enumerate() {
                    let (t, p) = tri;
                    let n = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
                    let base = first + t * 3;
                    normals[base] = n;
                    normals[base + 1] = n;
                    normals[base + 2] = n;
                }
            }
        }

        if positions.is_empty() {
            return Ok(None);
        }
        // glTF kennt nur Dreiecke; Polygon-Information gibt es nicht.
        let tri_count = (positions.len() / 3) as u32;
        Ok(Some(RawMesh {
            name,
            positions,
            normals: Some(normals),
            uvs: Some(uvs),
            sections,
            edge_flags: vec![0b111; tri_count as usize],
            polygons: tri_count,
        }))
    }

    fn default_material(&mut self) -> MaterialId {
        *self.default_material.get_or_insert_with(|| {
            let id = MaterialId(self.materials.len() as u32);
            self.materials.push("Default".to_owned());
            id
        })
    }
}

fn load_buffers(
    document: &gltf::Gltf,
    mut blob: Option<Vec<u8>>,
    base_dir: Option<&Path>,
) -> Result<Vec<Vec<u8>>, ImportError> {
    let mut buffers = Vec::with_capacity(document.buffers().len());
    for buffer in document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => blob.take().ok_or(ImportError::GlbWithoutBin)?,
            gltf::buffer::Source::Uri(uri) => {
                if let Some(rest) = uri.strip_prefix("data:") {
                    let (_, payload) = rest
                        .split_once(',')
                        .ok_or(ImportError::DataUriWithoutPayload)?;
                    base64::engine::general_purpose::STANDARD
                        .decode(payload)
                        .map_err(|e| ImportError::Gltf(format!("data-URI: {e}")))?
                } else {
                    let relative = percent_decode(uri);
                    let full = match base_dir {
                        Some(dir) => dir.join(&relative),
                        None => Path::new(&relative).to_path_buf(),
                    };
                    std::fs::read(&full)?
                }
            }
        };
        if data.len() < buffer.length() {
            return Err(ImportError::BufferTooShort {
                index: buffer.index(),
                actual: data.len(),
                declared: buffer.length(),
            });
        }
        buffers.push(data);
    }
    Ok(buffers)
}
