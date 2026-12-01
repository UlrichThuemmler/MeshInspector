//! GPU-Kopie einer Szene, auf Batching ausgelegt: **ein** Vertex-Buffer, **ein**
//! Index-Buffer und **ein** Storage-Buffer mit den Parametern aller Draw-Calls. Jeder
//! Draw liest seine Parameter über `instance_index`. Die Draws sind nach Material
//! sortiert, damit die Material-Bind-Group so selten wie möglich wechselt — eine
//! Pipeline für alles, das Mastermaterial.
//!
//! Ein Draw-Call entspricht einem Material-Abschnitt eines Meshes. Kanten- und
//! Normalen-Buffer für die Anzeige-Modi kommen lazy dazu.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use std::ops::Range;

use crate::scene::analysis::{self, LineVertex, NormalLines, NormalVertex};
use crate::scene::{MaterialId, MeshId, Scene};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// MikkTSpace-Tangente, w = Vorzeichen der Bitangente.
    pub tangent: [f32; 4],
}

impl Vertex {
    const ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![
        0 => Float32x3,
        1 => Float32x3,
        2 => Float32x2,
        3 => Float32x4,
    ];

    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &Self::ATTRIBUTES,
    };
}

/// Layout für `LineVertex` (Normalen-Overlay).
const LINE_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];

pub const LINE_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<LineVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &LINE_ATTRIBUTES,
};

/// Layout für `NormalVertex` (Normalen-Anzeige): wie `LINE_LAYOUT` plus Versatz zur Spitze.
const NORMAL_ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4, 2 => Float32x3];

pub const NORMAL_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<NormalVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &NORMAL_ATTRIBUTES,
};

/// Pro-Draw-Parameter im Storage-Buffer. 32 Byte, damit die Ausrichtung passt.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct MeshParams {
    pub tint: [f32; 4],
    /// x: Bit 0 = selektiert, Bit 1 = gehovert · y: Material-ID · z: Mesh-ID + 1.
    /// Der ID-Pass schreibt `z` und setzt für selektierte Meshes zusätzlich
    /// `ID_SELECTED_BIT` — so erkennt die Outline beliebig viele selektierte Meshes.
    pub flags: [u32; 4],
}

impl MeshParams {
    pub const FLAG_SELECTED: u32 = 1;
    pub const FLAG_HOVERED: u32 = 2;
}

/// Höchstes Bit im ID-Bild: das Mesh ist selektiert (siehe `id.wgsl`, `outline.wgsl`).
/// Wer einen ID-Pixel liest, maskiert es weg.
pub const ID_SELECTED_BIT: u32 = 1 << 31;

/// Ein Draw-Call innerhalb der gemeinsamen Buffer.
pub struct DrawRange {
    pub id: MeshId,
    pub material: MaterialId,
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: i32,
}

/// Buffer plus Anzahl der Elemente (Indizes bzw. Vertices).
pub struct CountedBuffer {
    pub buffer: wgpu::Buffer,
    pub count: u32,
    /// Ende des Abschnitts je Mesh (siehe `analysis::visible_ranges`); leer bei
    /// Buffern, die nicht nach Meshes gegliedert sind (Plugin-Overlay).
    pub mesh_ends: Vec<u32>,
}

impl CountedBuffer {
    /// Was zu zeichnen ist: alles, oder ohne die Abschnitte versteckter Meshes.
    /// `hidden` bekommt den Index in `Scene::meshes`; `None` = nichts ist versteckt.
    pub fn visible_ranges(&self, hidden: Option<&dyn Fn(usize) -> bool>) -> Vec<Range<u32>> {
        match hidden {
            Some(hidden) => analysis::visible_ranges(&self.mesh_ends, hidden),
            None => std::iter::once(0..self.count).collect(),
        }
    }
}

pub struct GpuScene {
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub params: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    /// Nach Material sortiert.
    pub draws: Vec<DrawRange>,
    /// Line-List-Indizes in `vertex_buffer` für Show Wire: Triangulierung und Polygone.
    pub edges: Option<CountedBuffer>,
    pub polygon_edges: Option<CountedBuffer>,
    /// Eigene Vertices für Show Splitted Vertex Normals.
    pub normal_lines: Option<CountedBuffer>,
    /// Linien-Overlay des offenen Plugins und der Stand von
    /// `Tab::plugin_lines_version`, für den es hochgeladen wurde.
    pub plugin_lines: Option<CountedBuffer>,
    pub plugin_lines_version: u64,
    /// Zweiter Vertex-Buffer für die Kanten der UV-Ansicht (`render/uv_space.rs`),
    /// angelegt beim ersten Öffnen der Ansicht.
    pub uv_draw_indices: Option<wgpu::Buffer>,
    /// Eine Bind-Group pro Material-ID (Texturen + Flags), indiziert über `MaterialId.0`.
    pub material_bind_groups: Vec<wgpu::BindGroup>,
    /// Stand von `Tab::materials_version`, für den die Bind-Groups gebaut wurden.
    pub materials_version: Option<u64>,
}

impl GpuScene {
    pub fn upload(
        device: &wgpu::Device,
        params_layout: &wgpu::BindGroupLayout,
        scene: &Scene,
    ) -> Self {
        let total_vertices: usize = scene.meshes.iter().map(|m| m.positions.len()).sum();
        let total_indices: usize = scene.meshes.iter().map(|m| m.indices.len()).sum();
        let total_draws: usize = scene.meshes.iter().map(|m| m.sections.len()).sum();

        let mut vertices = Vec::with_capacity(total_vertices);
        let mut indices = Vec::with_capacity(total_indices);
        let mut draws = Vec::with_capacity(total_draws);

        for mesh in &scene.meshes {
            let base_vertex = vertices.len() as i32;
            let base_index = indices.len() as u32;
            for section in &mesh.sections {
                draws.push(DrawRange {
                    id: mesh.id,
                    material: section.material,
                    first_index: base_index + section.first_index,
                    index_count: section.index_count,
                    base_vertex,
                });
            }
            vertices.extend(
                mesh.positions
                    .iter()
                    .zip(&mesh.normals)
                    .zip(&mesh.uvs)
                    .zip(&mesh.tangents)
                    .map(|(((p, n), uv), t)| Vertex {
                        position: p.to_array(),
                        normal: n.to_array(),
                        uv: uv.to_array(),
                        tangent: t.to_array(),
                    }),
            );
            indices.extend_from_slice(&mesh.indices);
        }
        // Stabil sortieren: gleiche Materialien hintereinander, Mesh-Reihenfolge bleibt.
        draws.sort_by_key(|d| d.material.0);

        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });

        // Mindestens ein Eintrag, ein leerer Storage-Buffer ist nicht erlaubt.
        let params_len = draws.len().max(1);
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene draw params"),
            size: (params_len * std::mem::size_of::<MeshParams>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene params bind group"),
            layout: params_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: params.as_entire_binding(),
            }],
        });

        Self {
            vertex_buffer,
            index_buffer,
            params,
            bind_group,
            draws,
            edges: None,
            polygon_edges: None,
            normal_lines: None,
            plugin_lines: None,
            plugin_lines_version: 0,
            uv_draw_indices: None,
            material_bind_groups: Vec::new(),
            materials_version: None,
        }
    }

    pub fn set_edges(&mut self, device: &wgpu::Device, edges: &crate::scene::analysis::WireEdges) {
        let upload = |label, data: &[u32], mesh_ends: &[u32]| {
            (!data.is_empty()).then(|| CountedBuffer {
                buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::cast_slice(data),
                    usage: wgpu::BufferUsages::INDEX,
                }),
                count: data.len() as u32,
                mesh_ends: mesh_ends.to_vec(),
            })
        };
        self.edges = upload("scene wire edges", &edges.triangles, &edges.triangle_ends);
        self.polygon_edges = upload("scene polygon edges", &edges.polygons, &edges.polygon_ends);
    }

    pub fn set_plugin_lines(&mut self, device: &wgpu::Device, lines: &[LineVertex], version: u64) {
        self.plugin_lines = (!lines.is_empty()).then(|| CountedBuffer {
            buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("plugin overlay lines"),
                contents: bytemuck::cast_slice(lines),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            count: lines.len() as u32,
            mesh_ends: Vec::new(),
        });
        self.plugin_lines_version = version;
    }

    pub fn set_normal_lines(&mut self, device: &wgpu::Device, lines: &NormalLines) {
        self.normal_lines = (!lines.vertices.is_empty()).then(|| CountedBuffer {
            buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("scene normal lines"),
                contents: bytemuck::cast_slice(&lines.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            count: lines.vertices.len() as u32,
            mesh_ends: lines.mesh_ends.clone(),
        });
    }
}
