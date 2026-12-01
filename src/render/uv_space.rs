//! UV-Space-Ansicht: zeigt statt der Szene in 3D ihre UV-Fläche in 2D — das Quadrat
//! 0–1 mit Raster, die Dreiecke aller Meshes als Kanten und optional gefüllt.
//!
//! Zwei Teile: [`UvView`] ist die reine Abbildung UV ↔ Bildschirm samt Zoom und
//! Verschieben (ohne GPU testbar), der Rest zeichnet. Gezeichnet wird auf der GPU aus
//! dem Vertex-Buffer der Szene — die UV-Koordinate dient als Position —, weil eine
//! Highpoly-Variante Millionen Dreiecke hat. Pipelines und Buffer entstehen erst, wenn
//! die Ansicht zum ersten Mal geöffnet wird; der Start zahlt dafür nichts.
//!
//! Der UV-Ursprung liegt wie überall im Programm oben links.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use wgpu::util::DeviceExt;

use super::gpu_scene::{DrawRange, GpuScene, MeshParams, Vertex};
use super::{draw_scene, uniform_entry, ViewportRenderer, COLOR_FORMAT, ID_FORMAT, MSAA_SAMPLES};
use crate::scene::{MeshId, Scene};
use crate::tab::{Tab, WireMode};

/// Anteil der kürzeren Viewport-Seite, den das Quadrat 0–1 bei Zoom 1 einnimmt — so
/// gewählt, dass es zwischen den Leisten oben und den Material-Karten unten frei liegt.
const FRAME_FRACTION: f32 = 0.72;
/// Faktor je Mausrad-Schritt.
const ZOOM_STEP: f32 = 1.15;
const MIN_ZOOM: f32 = 0.05;
/// Weit genug, um in einer 8k-Textur einzelne Texel zu trennen.
const MAX_ZOOM: f32 = 2000.0;

/// Ausschnitt der UV-Fläche: welcher UV-Punkt in der Mitte des Viewports liegt und wie
/// stark vergrößert wird. Bildschirmkoordinaten sind relativ zur linken oberen Ecke des
/// Viewports; die Einheit (Punkte oder Pixel) gibt `size` vor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UvView {
    pub center: Vec2,
    /// 1 = das Quadrat 0–1 füllt den Viewport mit etwas Rand.
    pub zoom: f32,
}

impl Default for UvView {
    fn default() -> Self {
        Self {
            center: Vec2::splat(0.5),
            zoom: 1.0,
        }
    }
}

impl UvView {
    /// Länge einer UV-Einheit auf dem Bildschirm, in der Einheit von `size`.
    pub fn units(&self, size: Vec2) -> f32 {
        (FRAME_FRACTION * size.min_element() * self.zoom).max(1e-6)
    }

    pub fn uv_to_screen(&self, uv: Vec2, size: Vec2) -> Vec2 {
        size * 0.5 + (uv - self.center) * self.units(size)
    }

    pub fn screen_to_uv(&self, point: Vec2, size: Vec2) -> Vec2 {
        self.center + (point - size * 0.5) / self.units(size)
    }

    /// Zoomt um `steps` Mausrad-Schritte; der UV-Punkt unter `cursor` bleibt stehen.
    pub fn zoom_at(&mut self, cursor: Vec2, size: Vec2, steps: f32) {
        let anchor = self.screen_to_uv(cursor, size);
        self.zoom = (self.zoom * ZOOM_STEP.powf(steps)).clamp(MIN_ZOOM, MAX_ZOOM);
        self.center += anchor - self.screen_to_uv(cursor, size);
    }

    /// Verschiebt den Inhalt um `delta` auf dem Bildschirm (Ziehen mit der Maus).
    pub fn pan(&mut self, delta: Vec2, size: Vec2) {
        self.center -= delta / self.units(size);
    }

    /// Rahmt das Quadrat 0–1 ein.
    pub fn frame(&mut self) {
        *self = Self::default();
    }

    /// `[sx, sy, ox, oy]` mit Clip = UV · s + o. `sy` ist negativ: v wächst nach unten,
    /// Clip-y nach oben.
    pub fn clip_transform(&self, size: Vec2) -> [f32; 4] {
        let units = self.units(size);
        let scale = Vec2::new(2.0 * units / size.x, -2.0 * units / size.y);
        let offset = -self.center * scale;
        [scale.x, scale.y, offset.x, offset.y]
    }
}

/// Zustand der UV-Ansicht eines Tabs.
#[derive(Clone, Copy, Debug)]
pub struct UvSpace {
    /// Der Reiter „UV-Space" ist gewählt. Gezeigt wird die Ansicht nur, wenn die Szene
    /// auch UVs hat — siehe `Tab::uv_space_active`.
    pub open: bool,
    pub view: UvView,
    /// Dreiecke halbtransparent füllen; Überlappungen werden dadurch dichter.
    pub fill: bool,
}

impl Default for UvSpace {
    fn default() -> Self {
        Self {
            open: false,
            view: UvView::default(),
            fill: true,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct UvUniform {
    transform: [f32; 4],
    /// xy = Größe in Pixeln, z = Checker-Kacheln je UV-Einheit
    viewport: [f32; 4],
    /// x = Checker als Hintergrund
    flags: [u32; 4],
}

/// Zweiter Vertex-Buffer der Kanten-Pipeline: je Vertex der Index des ersten
/// Draw-Calls seines Meshes (siehe [`vertex_draw_indices`]).
const DRAW_INDEX_ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![4 => Uint32];
const DRAW_INDEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<u32>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &DRAW_INDEX_ATTRIBUTES,
};

/// Pipelines und Uniform der UV-Ansicht. Entsteht beim ersten Öffnen.
pub(super) struct UvSpacePass {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    background: wgpu::RenderPipeline,
    fill: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    ids: wgpu::RenderPipeline,
}

impl UvSpacePass {
    fn new(device: &wgpu::Device, params_layout: &wgpu::BindGroupLayout) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("uv space shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/uv_space.wgsl").into()),
        });
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uv space layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT)],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uv space uniform"),
            size: std::mem::size_of::<UvUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uv space bind group"),
            layout: &view_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let background_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("uv background pipeline layout"),
            bind_group_layouts: &[Some(&view_layout)],
            immediate_size: 0,
        });
        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("uv mesh pipeline layout"),
            bind_group_layouts: &[Some(&view_layout), Some(params_layout)],
            immediate_size: 0,
        });

        let msaa = wgpu::MultisampleState {
            count: MSAA_SAMPLES,
            ..Default::default()
        };
        let color = |blend| {
            Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        // Kein Culling: In UV ist die Wicklung gespiegelter Inseln umgekehrt.
        let triangles = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        };
        let line_list = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        };

        // Ohne Tiefe: Die UV-Fläche hat keine, überlappende Inseln sollen sich mischen.
        let pipeline = |label,
                        layout: &wgpu::PipelineLayout,
                        vertex,
                        fragment,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                        target,
                        primitive,
                        multisample| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    targets: &[target],
                    compilation_options: Default::default(),
                }),
                primitive,
                depth_stencil: None,
                multisample,
                multiview_mask: None,
                cache: None,
            })
        };

        let background = pipeline(
            "uv background pipeline",
            &background_layout,
            "vs_background",
            "fs_background",
            &[],
            color(wgpu::BlendState::REPLACE),
            triangles,
            msaa,
        );
        let fill = pipeline(
            "uv fill pipeline",
            &mesh_layout,
            "vs_fill",
            "fs_fill",
            &[Some(Vertex::LAYOUT)],
            color(wgpu::BlendState::ALPHA_BLENDING),
            triangles,
            msaa,
        );
        let lines = pipeline(
            "uv lines pipeline",
            &mesh_layout,
            "vs_line",
            "fs_line",
            &[Some(Vertex::LAYOUT), Some(DRAW_INDEX_LAYOUT)],
            color(wgpu::BlendState::ALPHA_BLENDING),
            line_list,
            msaa,
        );
        let ids = pipeline(
            "uv id pipeline",
            &mesh_layout,
            "vs_fill",
            "fs_id",
            &[Some(Vertex::LAYOUT)],
            Some(wgpu::ColorTargetState {
                format: ID_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            }),
            triangles,
            Default::default(),
        );

        Self {
            buffer,
            bind_group,
            background,
            fill,
            lines,
            ids,
        }
    }
}

/// Je Vertex der szenenweiten Vertex-Reihenfolge der Index des ersten Draw-Calls seines
/// Meshes. Die Wire-Kantenlisten gelten für die ganze Szene und kennen keine Draw-Calls;
/// über diesen Wert finden die Kanten trotzdem Material-ID und Hervorhebung ihres Meshes
/// im Parameter-Buffer.
fn vertex_draw_indices(scene: &Scene, draws: &[DrawRange]) -> Vec<u32> {
    let mut first_draw: HashMap<MeshId, u32> = HashMap::with_capacity(scene.meshes.len());
    for (i, draw) in draws.iter().enumerate() {
        first_draw.entry(draw.id).or_insert(i as u32);
    }
    let total: usize = scene.meshes.iter().map(|m| m.positions.len()).sum();
    let mut indices = Vec::with_capacity(total);
    for mesh in &scene.meshes {
        // Ein Mesh ohne Abschnitt hat keine Dreiecke und damit keine Kanten.
        let draw = first_draw.get(&mesh.id).copied().unwrap_or(0);
        indices.resize(indices.len() + mesh.positions.len(), draw);
    }
    indices
}

/// Die einzige Stelle der UV-Ansicht, die Selektion und Hover des Tabs liest.
fn highlight_flags(tab: &Tab, id: MeshId) -> u32 {
    let mut flags = 0;
    if tab.selection.contains(id) {
        flags |= MeshParams::FLAG_SELECTED;
    }
    if tab.hovered == Some(id) {
        flags |= MeshParams::FLAG_HOVERED;
    }
    flags
}

impl ViewportRenderer {
    /// Zeichnet die UV-Ansicht des Tabs in dasselbe Target wie die 3D-Szene. Setzt
    /// voraus, was `render` vorher erledigt: Target in `size`, Szene auf der GPU,
    /// Kanten-Analyse angestoßen. `cursor` wie in `render` — das Mesh unter dem Zeiger
    /// kommt über denselben ID-Buffer und denselben Picker einen Frame später zurück.
    pub(super) fn render_uv_space(
        &mut self,
        tab: &mut Tab,
        scene: &Scene,
        size: [u32; 2],
        cursor: Option<[u32; 2]>,
    ) -> Option<egui::TextureId> {
        if self.uv_space.is_none() {
            let started = std::time::Instant::now();
            self.uv_space = Some(UvSpacePass::new(&self.device, &self.params_layout));
            log::info!(
                "UV-Space: Pipelines in {:.0} ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        {
            let gpu = tab.gpu.as_mut()?;
            if gpu.uv_draw_indices.is_none() {
                let indices = vertex_draw_indices(scene, &gpu.draws);
                gpu.uv_draw_indices = (!indices.is_empty()).then(|| {
                    self.device
                        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("uv space draw indices"),
                            contents: bytemuck::cast_slice(&indices),
                            usage: wgpu::BufferUsages::VERTEX,
                        })
                });
            }
        }
        let gpu: &GpuScene = tab.gpu.as_ref()?;
        let pass_data = self.uv_space.as_ref()?;
        let target = self.target.as_ref()?;

        let view = tab.uv_space.view;
        let transform = view.clip_transform(Vec2::new(size[0] as f32, size[1] as f32));
        self.queue.write_buffer(
            &pass_data.buffer,
            0,
            bytemuck::bytes_of(&UvUniform {
                transform,
                viewport: [
                    size[0] as f32,
                    size[1] as f32,
                    tab.view_modes.checker_tiles as f32,
                    0.0,
                ],
                flags: [tab.view_modes.uv_checker as u32, 0, 0, 0],
            }),
        );
        let params: Vec<MeshParams> = gpu
            .draws
            .iter()
            .map(|draw| MeshParams {
                tint: [1.0; 4],
                flags: [
                    highlight_flags(tab, draw.id),
                    draw.material.0,
                    draw.id.0 + 1,
                    0,
                ],
            })
            .collect();
        if !params.is_empty() {
            self.queue
                .write_buffer(&gpu.params, 0, bytemuck::cast_slice(&params));
        }

        // Versteckte Meshes fehlen auch in der UV-Ansicht: Wer ein Mesh ausblendet, will
        // die Inseln der übrigen sehen.
        let hidden_draw = |id: MeshId| tab.is_hidden(id);
        let hidden_meshes: Vec<bool> = tab
            .scene()
            .map(|scene| scene.meshes.iter().map(|m| tab.is_hidden(m.id)).collect())
            .unwrap_or_default();
        let hidden_mesh = |index: usize| hidden_meshes.get(index).copied().unwrap_or(false);
        let hidden_mesh: Option<&dyn Fn(usize) -> bool> = tab
            .any_hidden()
            .then_some(&hidden_mesh as &dyn Fn(usize) -> bool);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("uv space encoder"),
            });

        // Mesh-IDs nur, wenn der Zeiger über der Ansicht liegt: Der Pass zeichnet alle
        // Dreiecke ein zweites Mal und dient allein dem Picking.
        if cursor.is_some() {
            let id_view = target.id_texture.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("uv id pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &id_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&pass_data.ids);
            pass.set_bind_group(0, &pass_data.bind_group, &[]);
            pass.set_bind_group(1, &gpu.bind_group, &[]);
            draw_scene(&mut pass, gpu, &hidden_draw, None);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("uv space pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.msaa_view,
                    depth_slice: None,
                    resolve_target: Some(&target.resolve_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_bind_group(0, &pass_data.bind_group, &[]);
            pass.set_pipeline(&pass_data.background);
            pass.draw(0..3, 0..1);

            pass.set_bind_group(1, &gpu.bind_group, &[]);
            if tab.uv_space.fill {
                pass.set_pipeline(&pass_data.fill);
                draw_scene(&mut pass, gpu, &hidden_draw, None);
            }
            // Wie in 3D: Polygonkanten, solange nicht ausdrücklich die Triangulierung
            // gewählt ist; ohne Polygon-Information (glTF) alle Dreieckskanten.
            let edges = match tab.view_modes.wire {
                WireMode::Triangles => gpu.edges.as_ref(),
                _ => gpu.polygon_edges.as_ref().or(gpu.edges.as_ref()),
            };
            if let (Some(edges), Some(draw_indices)) = (edges, &gpu.uv_draw_indices) {
                pass.set_pipeline(&pass_data.lines);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, draw_indices.slice(..));
                pass.set_index_buffer(edges.buffer.slice(..), wgpu::IndexFormat::Uint32);
                for range in edges.visible_ranges(hidden_mesh) {
                    pass.draw_indexed(range, 0, 0..1);
                }
            }
        }

        // Schlüssel der Picking-Anfrage: Ausschnitt und Füllung statt der Kamera. Die
        // letzte Zeile kommt in keiner Kameramatrix vor, eine 3D-Anfrage gilt also nie
        // als Antwort für diese Ansicht.
        let view_key = [
            transform,
            [size[0] as f32, size[1] as f32, 0.0, 0.0],
            [0.0; 4],
            [-1.0; 4],
        ];
        let requested = self.picker.request(
            &mut encoder,
            &target.id_texture,
            size,
            cursor,
            view_key,
            tab.visibility_version,
        );
        self.queue.submit(Some(encoder.finish()));
        self.picker.after_submit(requested, cursor.is_some());

        Some(target.texture_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::primitives;

    const SIZE: Vec2 = Vec2::new(1200.0, 800.0);

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).abs().max_element() < 1e-3
    }

    #[test]
    fn framed_view_centres_the_unit_square_with_origin_top_left() {
        let view = UvView::default();
        let side = FRAME_FRACTION * 800.0;
        let top_left = view.uv_to_screen(Vec2::ZERO, SIZE);
        let bottom_right = view.uv_to_screen(Vec2::ONE, SIZE);
        // (0,0) liegt oben links, v wächst nach unten.
        assert!(close(
            top_left,
            Vec2::new(600.0 - side / 2.0, 400.0 - side / 2.0)
        ));
        assert!(close(bottom_right - top_left, Vec2::splat(side)));
    }

    #[test]
    fn screen_and_uv_round_trip_under_zoom_and_pan() {
        let mut view = UvView::default();
        view.zoom_at(Vec2::new(900.0, 150.0), SIZE, 7.0);
        view.pan(Vec2::new(-130.0, 55.0), SIZE);
        for uv in [Vec2::ZERO, Vec2::new(0.3, 0.9), Vec2::new(-2.0, 4.5)] {
            let back = view.screen_to_uv(view.uv_to_screen(uv, SIZE), SIZE);
            assert!(close(back, uv), "{uv} → {back}");
        }
    }

    #[test]
    fn zoom_keeps_the_point_under_the_cursor() {
        let mut view = UvView::default();
        let cursor = Vec2::new(320.0, 610.0);
        let before = view.screen_to_uv(cursor, SIZE);
        view.zoom_at(cursor, SIZE, 5.0);
        assert!(view.zoom > 1.9);
        assert!(close(view.screen_to_uv(cursor, SIZE), before));
        view.zoom_at(cursor, SIZE, -12.0);
        assert!(close(view.screen_to_uv(cursor, SIZE), before));
        // Die Grenzen halten auch bei absurden Schritten.
        view.zoom_at(cursor, SIZE, 1e4);
        assert_eq!(view.zoom, MAX_ZOOM);
        view.zoom_at(cursor, SIZE, -1e4);
        assert_eq!(view.zoom, MIN_ZOOM);
    }

    #[test]
    fn pan_moves_the_content_with_the_pointer_and_frame_resets() {
        let mut view = UvView::default();
        view.zoom_at(SIZE * 0.5, SIZE, 3.0);
        let grabbed = Vec2::new(500.0, 300.0);
        let uv = view.screen_to_uv(grabbed, SIZE);
        let delta = Vec2::new(40.0, -25.0);
        view.pan(delta, SIZE);
        assert!(close(view.uv_to_screen(uv, SIZE), grabbed + delta));
        view.frame();
        assert_eq!(view, UvView::default());
    }

    #[test]
    fn clip_transform_matches_the_screen_mapping() {
        let mut view = UvView::default();
        view.zoom_at(Vec2::new(200.0, 700.0), SIZE, 4.0);
        let [sx, sy, ox, oy] = view.clip_transform(SIZE);
        assert!(sy < 0.0, "v nach unten heißt Clip-y nach oben gespiegelt");
        for uv in [Vec2::ZERO, Vec2::ONE, Vec2::new(0.25, 0.75)] {
            let clip = Vec2::new(uv.x * sx + ox, uv.y * sy + oy);
            // Clip (-1..1, y nach oben) → Bildschirm (0..size, y nach unten).
            let screen = Vec2::new((clip.x + 1.0) * 0.5, (1.0 - clip.y) * 0.5) * SIZE;
            assert!(close(screen, view.uv_to_screen(uv, SIZE)));
        }
    }

    #[test]
    fn every_vertex_points_at_the_first_draw_of_its_mesh() {
        let scene = primitives::test_scene();
        // Draws wie nach dem Upload: nach Material sortiert, also nicht in Mesh-Reihenfolge.
        let mut draws: Vec<DrawRange> = scene
            .meshes
            .iter()
            .flat_map(|mesh| {
                mesh.sections.iter().map(|section| DrawRange {
                    id: mesh.id,
                    material: section.material,
                    first_index: section.first_index,
                    index_count: section.index_count,
                    base_vertex: 0,
                })
            })
            .collect();
        draws.reverse();
        draws.sort_by_key(|d| std::cmp::Reverse(d.material.0));

        let indices = vertex_draw_indices(&scene, &draws);
        let total: usize = scene.meshes.iter().map(|m| m.positions.len()).sum();
        assert_eq!(indices.len(), total);
        let mut offset = 0;
        for mesh in &scene.meshes {
            for &draw in &indices[offset..offset + mesh.positions.len()] {
                assert_eq!(draws[draw as usize].id, mesh.id);
            }
            offset += mesh.positions.len();
        }
    }
}
