//! Viewport-Renderer. Zeichnet die Szene in ein Offscreen-Target mit eigenem
//! Depth-Buffer und reicht das Ergebnis als Textur an egui weiter.
//!
//! Der Umweg über ein eigenes Target statt eines Paint-Callbacks in egui's Render-Pass
//! ist Absicht: So gehören uns Depth-Buffer, MSAA, Auflösung, ID-Buffer und
//! Post-Processing vollständig.
//!
//! Pro Frame drei Pässe:
//! 1. **PBR** in das MSAA-Target (plus Wire- und Normalen-Overlays), Resolve in die
//!    egui-Textur.
//! 2. **ID** in ein `R32Uint`-Target (Mesh-ID + 1), ohne MSAA.
//! 3. **Outline** als Fullscreen-Pass über das aufgelöste Bild, Kanten aus dem ID-Bild.
//!
//! Picking: der ID-Pixel unter dem Cursor wird in einen Buffer kopiert und asynchron
//! gemappt; das Ergebnis liegt einen Frame später vor.
//!
//! Mastermaterial: eine Pipeline für alle Materialien. Pro Material-ID gibt es eine
//! Bind-Group (Base Color, Normal Map, Mask, Sampler, Flags); die Draws sind nach
//! Material sortiert, gewechselt wird nur, wenn sich das Material ändert.

pub mod camera;
pub mod environment;
pub mod gpu_scene;
pub mod ibl;
pub mod uv_space;

use std::sync::mpsc;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use egui::epaint::mutex::RwLock;
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::scene::analysis::{self, AnalysisJob};
use crate::scene::MeshId;
use crate::tab::Tab;
use crate::texture::{Channel, DefaultTextures, MaterialTextures, SlotTexture, TextureStore};
use environment::{EnvironmentSource, EnvironmentState, EnvironmentStatus, IblWorker, Outcome};
use gpu_scene::{GpuScene, MeshParams, Vertex, ID_SELECTED_BIT, LINE_LAYOUT};
use ibl::IblData;

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const ID_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
/// Welt-Normalen des ID-Passes (0..1 kodiert) für SSAO.
const NORMAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// SSAO-Faktor, roh und geblurrt.
const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
const ENV_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const MSAA_SAMPLES: u32 = 4;
/// Kantenlänge der Shadow Map des Key Lights.
const SHADOW_SIZE: u32 = 2048;
/// SSAO-Radius relativ zum Radius der Szenen-Bounds; Bias relativ zum Radius.
const SSAO_RADIUS_FRACTION: f32 = 0.1;
const SSAO_BIAS_FRACTION: f32 = 0.02;
const SSAO_INTENSITY: f32 = 2.0;

/// Helligkeit der Umgebung relativ zum analytischen Rig.
const ENV_INTENSITY: f32 = 1.0;
const EXPOSURE: f32 = 1.0;
/// Mittlere Radiance, auf die jede Umgebung normiert wird (Fallback und HDRI). Auch die
/// Thumbnails der HDRI-Auswahl belichten darauf (`hdri::thumbnail`).
pub(crate) const ENV_TARGET_MEAN: f32 = 0.75;
/// Obergrenze der hellsten diffusen Beleuchtung E/π nach der Normierung auf
/// `ENV_TARGET_MEAN` (Luminanz). 1,18 ist der Wert des eingebauten Studios
/// (`assets/studio.hdr`), siehe `environment_scale`.
pub(crate) const ENV_PEAK_IRRADIANCE: f32 = 1.18;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    /// x = Drehung von Licht-Rig und Umgebung um Y in Radiant,
    /// y = Checker-Kacheln je UV-Einheit
    light: [f32; 4],
    /// x = UV-Checker, y = Normal Map Shade, z = Schatten, w = SSAO
    modes: [u32; 4],
    /// Kantenfarbe von Show Wire, linear RGB + Alpha. Steht hinten, damit Shader, die sie
    /// nicht brauchen, ihre kürzere `Camera`-Struktur behalten können.
    wire_color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightingUniform {
    sh: [[f32; 4]; 9],
    /// x = Cubemap-Mips, y = Exposure
    params: [f32; 4],
    /// Weißabgleich und Intensität der Umgebung pro Kanal (rgb).
    env_scale: [f32; 4],
    /// Welt → Clip des Key Lights; wird pro Frame separat geschrieben.
    shadow_view_proj: [[f32; 4]; 4],
    /// x = Weltgröße eines Shadow-Map-Texels, y = Kantenlänge der Shadow Map
    shadow_params: [f32; 4],
}

/// Uniform des SSAO-Passes, siehe `ssao.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SsaoUniform {
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    inv_proj: [[f32; 4]; 4],
    /// x = Radius, y = Bias (beide Welt), z = Intensität
    params: [f32; 4],
}

/// Uniform des Shadow-Passes: nur die Licht-Matrix.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShadowUniform {
    view_proj: [[f32; 4]; 4],
}

/// Orthografische Sicht des Key Lights auf die Szenen-Bounds; liefert die Matrix und
/// die Weltgröße eines Shadow-Map-Texels.
fn key_light_matrix(bounds: &crate::scene::Aabb, yaw: f32) -> (Mat4, f32) {
    let dir = rotate_y(Vec3::new(-0.6, 0.8, 0.7).normalize(), yaw);
    let (center, radius) = if bounds.is_empty() {
        (Vec3::ZERO, 1.0)
    } else {
        let center = (bounds.min + bounds.max) * 0.5;
        (center, ((bounds.max - bounds.min).length() * 0.5).max(1e-3))
    };
    let eye = center + dir * radius * 2.0;
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    let view = glam::camera::rh::view::look_at_mat4(eye, center, up);
    let proj = glam::camera::rh::proj::directx::orthographic(
        -radius,
        radius,
        -radius,
        radius,
        radius,
        3.0 * radius,
    );
    (proj * view, 2.0 * radius / SHADOW_SIZE as f32)
}

/// Gleiche Drehung wie `rotate_y` in `pbr.wgsl`.
fn rotate_y(v: Vec3, angle: f32) -> Vec3 {
    let (s, c) = angle.sin_cos();
    Vec3::new(c * v.x + s * v.z, v.y, -s * v.x + c * v.z)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OutlineUniform {
    hovered: u32,
    _pad: [u32; 3],
}

/// Flags eines Materials, siehe `pbr.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    /// Bit 0 Base Color · 1 Normal Map · 2 Mask · 3 Normal DirectX · 4 Normal zweikanalig
    flags: [u32; 4],
}

struct Target {
    size: [u32; 2],
    msaa_view: wgpu::TextureView,
    resolve_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    id_texture: wgpu::Texture,
    id_depth_view: wgpu::TextureView,
    normal_view: wgpu::TextureView,
    ao_raw_view: wgpu::TextureView,
    ao_view: wgpu::TextureView,
    outline_bind_group: wgpu::BindGroup,
    /// Eingaben des SSAO-Passes: Tiefe und Normalen des ID-Passes.
    ssao_bind_group: wgpu::BindGroup,
    /// Eingaben des Blur-Passes: rohes SSAO und Tiefe.
    blur_bind_group: wgpu::BindGroup,
    /// Group 0 von ID- und PBR-Pass: Kamera-Uniform plus geblurrtes SSAO.
    camera_bind_group: wgpu::BindGroup,
    texture_id: egui::TextureId,
}

struct EnvironmentGpu {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

/// Shadow Map des Key Lights, feste Größe, lebt so lange wie der Renderer.
struct ShadowMap {
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
}

/// Asynchrones Auslesen des ID-Pixels unter dem Cursor.
struct Picker {
    buffer: wgpu::Buffer,
    /// Belegt, solange eine Map-Anfrage läuft.
    pending: Option<mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    /// Zuletzt gelesene Mesh-ID (+1, 0 = nichts).
    last: u32,
    /// Cursor, Kamera und Sichtbarkeits-Stand (`Tab::visibility_version`) der letzten
    /// Anfrage. Solange sich nichts davon ändert, ist das Ergebnis noch gültig — ohne
    /// diese Prüfung würde ein ruhender Cursor über dem Viewport endlos neue Anfragen
    /// und damit Repaints auslösen.
    last_request: Option<([u32; 2], [[f32; 4]; 4], u64)>,
}

impl Picker {
    /// Kopiert den ID-Pixel unter dem Cursor in den Buffer, wenn keine Anfrage läuft und
    /// sich Cursor oder Ansicht (`view_key`) seit der letzten geändert haben. Gibt zurück,
    /// ob kopiert wurde; dann muss nach dem Submit gemappt werden (`after_submit`).
    fn request(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        id_texture: &wgpu::Texture,
        size: [u32; 2],
        cursor: Option<[u32; 2]>,
        view_key: [[f32; 4]; 4],
        visibility: u64,
    ) -> bool {
        // Auch ein Verstecken oder Einblenden ändert, was unter dem Cursor liegt.
        let request_key = cursor.map(|c| (c, view_key, visibility));
        let stale = request_key.is_some() && request_key != self.last_request;
        let (Some(cursor), None, true) = (cursor, &self.pending, stale) else {
            return false;
        };
        self.last_request = request_key;
        let x = cursor[0].min(size[0] - 1);
        let y = cursor[1].min(size[1] - 1);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: id_texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        true
    }

    fn after_submit(&mut self, requested: bool, has_cursor: bool) {
        if requested {
            let (sender, receiver) = mpsc::channel();
            self.buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            self.pending = Some(receiver);
        } else if !has_cursor {
            self.last = 0;
        }
    }
}

pub struct ViewportRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    egui_renderer: Arc<RwLock<egui_wgpu::Renderer>>,
    pbr_pipeline: wgpu::RenderPipeline,
    wire_pipeline: wgpu::RenderPipeline,
    lines_pipeline: wgpu::RenderPipeline,
    id_pipeline: wgpu::RenderPipeline,
    outline_pipeline: wgpu::RenderPipeline,
    outline_layout: wgpu::BindGroupLayout,
    outline_buffer: wgpu::Buffer,
    ssao_pipeline: wgpu::RenderPipeline,
    ssao_layout: wgpu::BindGroupLayout,
    ssao_buffer: wgpu::Buffer,
    blur_pipeline: wgpu::RenderPipeline,
    blur_layout: wgpu::BindGroupLayout,
    screen_sampler: wgpu::Sampler,
    camera_layout: wgpu::BindGroupLayout,
    camera_buffer: wgpu::Buffer,
    params_layout: wgpu::BindGroupLayout,
    lighting_layout: wgpu::BindGroupLayout,
    lighting_buffer: wgpu::Buffer,
    env_sampler: wgpu::Sampler,
    environment: EnvironmentGpu,
    shadow: ShadowMap,
    /// Rechnet Umgebungen im Hintergrund vor; `env_state` weiß, welche gezeigt wird und
    /// welche Generation zuletzt angefordert wurde.
    ibl_worker: IblWorker,
    env_state: EnvironmentState,
    /// Meldungen für `Notices` (HDRI fehlt oder ist defekt), abgeholt von `app.rs`.
    notices: Vec<String>,
    material_layout: wgpu::BindGroupLayout,
    material_sampler: wgpu::Sampler,
    default_material: wgpu::BindGroup,
    defaults: DefaultTextures,
    texture_store: TextureStore,
    picker: Picker,
    target: Option<Target>,
    /// Pipelines der UV-Space-Ansicht; entstehen beim ersten Öffnen, nicht beim Start.
    uv_space: Option<uv_space::UvSpacePass>,
    /// Kantenfarbe von Show Wire für das Kamera-Uniform, linear (`set_wire_color`).
    wire_color: [f32; 4],
    /// Längenfaktor der Normalen-Anzeige (`set_normal_length`), als `camera.light.z`.
    normal_length: f32,
    /// Pipeline der Normalen-Anzeige; entsteht beim ersten Einschalten von Show Splitted
    /// Vertex Normals, nicht beim Start. Dafür bleiben Shader und Layout aufgehoben.
    normals_pipeline: Option<wgpu::RenderPipeline>,
    lines_shader: wgpu::ShaderModule,
    camera_only_layout: wgpu::PipelineLayout,
}

/// sRGB-Kanal (0–255) nach linear, wie es der sRGB-Render-Target beim Schreiben umkehrt.
fn srgb_to_linear(channel: u8) -> f32 {
    let c = channel as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

impl ViewportRenderer {
    /// Längenfaktor der Normalen-Anzeige. Geht über das Kamera-Uniform an den Shader, der
    /// die Spitzen damit verschiebt: kein Neubau der Linien, deshalb auch beim Ziehen.
    pub fn set_normal_length(&mut self, factor: f32) {
        self.normal_length = factor;
    }

    /// Kantenfarbe von Show Wire aus der Einstellung (sRGB, Alpha unmultipliziert). Wirkt
    /// mit dem nächsten gerenderten Bild; das Kamera-Uniform wird ohnehin jedes Bild
    /// geschrieben.
    pub fn set_wire_color(&mut self, [r, g, b, a]: [u8; 4]) {
        self.wire_color = [
            srgb_to_linear(r),
            srgb_to_linear(g),
            srgb_to_linear(b),
            a as f32 / 255.0,
        ];
    }

    /// `environment` ist die Umgebung aus den Einstellungen (bzw. `--hdri=`); sie wird
    /// wie das eingebaute Studio im IBL-Worker geladen, nicht hier.
    pub fn new(render_state: &egui_wgpu::RenderState, environment: EnvironmentSource) -> Self {
        let started = std::time::Instant::now();
        let device = render_state.device.clone();
        let queue = render_state.queue.clone();

        // wgpu behandelt Validierungsfehler standardmäßig als fatal (Panic). Für ein
        // Prüfwerkzeug ist Weiterlaufen mit Fehlermeldung besser: Ein Treiber, der einen
        // Shader ablehnt, soll nicht die ganze Sitzung mit allen Tabs beenden.
        device.on_uncaptured_error(Arc::new(|error: wgpu::Error| {
            log::error!("GPU-Fehler: {error}");
        }));

        let shader = |label, source: &str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let pbr_shader = shader("pbr shader", include_str!("shaders/pbr.wgsl"));
        let wire_shader = shader("wire shader", include_str!("shaders/wire.wgsl"));
        let lines_shader = shader("lines shader", include_str!("shaders/lines.wgsl"));
        let id_shader = shader("id shader", include_str!("shaders/id.wgsl"));
        let outline_shader = shader("outline shader", include_str!("shaders/outline.wgsl"));
        let shadow_shader = shader("shadow shader", include_str!("shaders/shadow.wgsl"));
        let ssao_shader = shader("ssao shader", include_str!("shaders/ssao.wgsl"));
        let blur_shader = shader("ssao blur shader", include_str!("shaders/ssao_blur.wgsl"));

        let texture_entry = |binding, sample_type, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let float_tex = wgpu::TextureSampleType::Float { filterable: true };

        // Kamera plus das bildschirmgroße SSAO-Ergebnis (wgpu erlaubt nur vier Groups);
        // die Bind-Group entsteht deshalb pro Target in `ensure_target`.
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                texture_entry(1, float_tex, wgpu::TextureViewDimension::D2),
                sampler_entry(2),
            ],
        });
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh params layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let lighting_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lighting layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                texture_entry(1, float_tex, wgpu::TextureViewDimension::Cube),
                sampler_entry(2),
                texture_entry(
                    3,
                    wgpu::TextureSampleType::Depth,
                    wgpu::TextureViewDimension::D2,
                ),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow layout"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX)],
        });
        let depth_tex = wgpu::TextureSampleType::Depth;
        let ssao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1, depth_tex, wgpu::TextureViewDimension::D2),
                texture_entry(2, float_tex, wgpu::TextureViewDimension::D2),
            ],
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao blur layout"),
            entries: &[
                texture_entry(0, float_tex, wgpu::TextureViewDimension::D2),
                texture_entry(1, depth_tex, wgpu::TextureViewDimension::D2),
            ],
        });
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1, float_tex, wgpu::TextureViewDimension::D2),
                texture_entry(2, float_tex, wgpu::TextureViewDimension::D2),
                texture_entry(3, float_tex, wgpu::TextureViewDimension::D2),
                sampler_entry(4),
            ],
        });
        let outline_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("outline layout"),
            entries: &[
                texture_entry(
                    0,
                    wgpu::TextureSampleType::Uint,
                    wgpu::TextureViewDimension::D2,
                ),
                uniform_entry(1, wgpu::ShaderStages::FRAGMENT),
            ],
        });

        let uniform_buffer = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let camera_buffer = uniform_buffer("camera uniform", std::mem::size_of::<CameraUniform>());
        let lighting_buffer =
            uniform_buffer("lighting uniform", std::mem::size_of::<LightingUniform>());
        let outline_buffer =
            uniform_buffer("outline uniform", std::mem::size_of::<OutlineUniform>());
        let shadow_buffer = uniform_buffer("shadow uniform", std::mem::size_of::<ShadowUniform>());
        let ssao_buffer = uniform_buffer("ssao uniform", std::mem::size_of::<SsaoUniform>());

        let env_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("environment sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // Anisotrop 16x für Material-Texturen (Feedback-Runde 1).
        let material_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });

        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pbr pipeline layout"),
            bind_group_layouts: &[
                Some(&camera_layout),
                Some(&params_layout),
                Some(&lighting_layout),
                Some(&material_layout),
            ],
            immediate_size: 0,
        });
        let id_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("id pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&params_layout)],
            immediate_size: 0,
        });
        let camera_only_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("camera-only pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        let outline_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("outline pipeline layout"),
                bind_group_layouts: &[Some(&outline_layout)],
                immediate_size: 0,
            });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow pipeline layout"),
                bind_group_layouts: &[Some(&shadow_layout)],
                immediate_size: 0,
            });
        let ssao_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao pipeline layout"),
            bind_group_layouts: &[Some(&ssao_layout)],
            immediate_size: 0,
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao blur pipeline layout"),
            bind_group_layouts: &[Some(&blur_layout)],
            immediate_size: 0,
        });

        // Kein Culling: importierte Dateien haben nicht zuverlässig eine einheitliche
        // Wicklung, und ein Prüfwerkzeug soll nichts verschlucken.
        let triangles = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        };
        let lines = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        };
        let depth_write = wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        };
        // Overlays testen gegen die Tiefe, schreiben sie aber nicht.
        let depth_test_only = wgpu::DepthStencilState {
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            ..depth_write.clone()
        };
        let msaa = wgpu::MultisampleState {
            count: MSAA_SAMPLES,
            ..Default::default()
        };
        let color_target = |blend| {
            Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };

        let pbr_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pbr pipeline"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &pbr_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &pbr_shader,
                entry_point: Some("fs_main"),
                targets: &[color_target(Some(wgpu::BlendState::REPLACE))],
                compilation_options: Default::default(),
            }),
            primitive: triangles,
            depth_stencil: Some(depth_write.clone()),
            multisample: msaa,
            multiview_mask: None,
            cache: None,
        });

        let wire_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("wire pipeline"),
            layout: Some(&camera_only_layout),
            vertex: wgpu::VertexState {
                module: &wire_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &wire_shader,
                entry_point: Some("fs_main"),
                targets: &[color_target(Some(wgpu::BlendState::ALPHA_BLENDING))],
                compilation_options: Default::default(),
            }),
            primitive: lines,
            depth_stencil: Some(depth_test_only.clone()),
            multisample: msaa,
            multiview_mask: None,
            cache: None,
        });

        let lines_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lines pipeline"),
            layout: Some(&camera_only_layout),
            vertex: wgpu::VertexState {
                module: &lines_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(LINE_LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &lines_shader,
                entry_point: Some("fs_main"),
                targets: &[color_target(Some(wgpu::BlendState::ALPHA_BLENDING))],
                compilation_options: Default::default(),
            }),
            primitive: lines,
            depth_stencil: Some(depth_test_only),
            multisample: msaa,
            multiview_mask: None,
            cache: None,
        });

        let id_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("id pipeline"),
            layout: Some(&id_layout),
            vertex: wgpu::VertexState {
                module: &id_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &id_shader,
                entry_point: Some("fs_main"),
                targets: &[
                    Some(wgpu::ColorTargetState {
                        format: ID_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                    Some(wgpu::ColorTargetState {
                        format: NORMAL_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: triangles,
            depth_stencil: Some(depth_write),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // Shadow-Pass: nur Tiefe, mit Slope-Bias gegen Acne. Kein Culling, wie überall.
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: triangles,
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let shadow_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow map"),
            size: wgpu::Extent3d {
                width: SHADOW_SIZE,
                height: SHADOW_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow bind group"),
            layout: &shadow_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: shadow_buffer.as_entire_binding(),
            }],
        });
        let shadow = ShadowMap {
            view: shadow_texture.create_view(&Default::default()),
            sampler: shadow_sampler,
            buffer: shadow_buffer,
            bind_group: shadow_bind_group,
            pipeline: shadow_pipeline,
        };

        // Fullscreen-Pässe ohne Tiefe: SSAO und sein Blur schreiben je ein R8-Bild.
        let fullscreen = |label, layout, module, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let ssao_pipeline = fullscreen(
            "ssao pipeline",
            &ssao_pipeline_layout,
            &ssao_shader,
            AO_FORMAT,
        );
        let blur_pipeline = fullscreen(
            "ssao blur pipeline",
            &blur_pipeline_layout,
            &blur_shader,
            AO_FORMAT,
        );
        let screen_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("screen sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let outline_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("outline pipeline"),
            layout: Some(&outline_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &outline_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_main"),
                targets: &[color_target(Some(wgpu::BlendState::ALPHA_BLENDING))],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // Bis die IBL-Berechnung fertig ist: schwarze 1x1-Cubemap und Null-SH.
        // Das analytische Rig beleuchtet ab dem ersten Frame, die Umgebung kommt nach.
        let placeholder = ibl::IblData {
            sh: [[0.0; 4]; 9],
            mips: vec![ibl::CubeMip {
                size: 1,
                data: vec![0; 6 * 4],
            }],
        };
        let environment_gpu = upload_environment(
            &device,
            &queue,
            &lighting_layout,
            &lighting_buffer,
            &env_sampler,
            &shadow,
            &placeholder,
        );

        // Auch das Dekodieren des HDRI läuft im Worker, nicht hier im Startpfad.
        let ibl_worker = IblWorker::spawn();
        let mut env_state = EnvironmentState::default();
        if let Some(generation) = env_state.request(environment.clone()) {
            ibl_worker.request(generation, environment);
        }

        let defaults = DefaultTextures::new(&device, &queue);
        let texture_store = TextureStore::default();
        let default_material = material_bind_group(
            &device,
            &material_layout,
            &material_sampler,
            &defaults,
            &texture_store,
            &MaterialTextures::default(),
        );

        let picker = Picker {
            // Eine Zeile muss auf 256 Byte ausgerichtet sein, auch für einen Pixel.
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pick buffer"),
                size: wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            pending: None,
            last: 0,
            last_request: None,
        };

        log::info!(
            "Renderer bereit: Pipelines und Shader in {:.0} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );

        Self {
            device,
            queue,
            egui_renderer: render_state.renderer.clone(),
            pbr_pipeline,
            wire_pipeline,
            lines_pipeline,
            id_pipeline,
            outline_pipeline,
            outline_layout,
            outline_buffer,
            ssao_pipeline,
            ssao_layout,
            ssao_buffer,
            blur_pipeline,
            blur_layout,
            screen_sampler,
            camera_layout,
            camera_buffer,
            params_layout,
            lighting_layout,
            lighting_buffer,
            env_sampler,
            environment: environment_gpu,
            shadow,
            ibl_worker,
            env_state,
            notices: Vec::new(),
            material_layout,
            material_sampler,
            default_material,
            defaults,
            texture_store,
            picker,
            target: None,
            uv_space: None,
            wire_color: [0.08, 0.08, 0.08, 0.8],
            normal_length: crate::settings::DEFAULT_NORMAL_LENGTH,
            normals_pipeline: None,
            lines_shader,
            camera_only_layout,
        }
    }

    /// Die zuletzt gerenderte Viewport-Textur. Wird gezeigt, solange das Fenster
    /// keinen Fokus hat und deshalb nicht neu gerendert wird.
    pub fn last_texture(&self) -> Option<egui::TextureId> {
        self.target.as_ref().map(|t| t.texture_id)
    }

    /// Holt GPU-Rückmeldungen und fertige Hintergrundarbeit ab — **jeden Frame**, auch
    /// wenn kein Viewport gerendert wird (kein Tab, kein Fokus, Fenster in Bewegung).
    /// Sonst bleibt `work_pending` wahr und die App zeichnet endlos alle 16 ms weiter:
    /// Genau das ließ ein leeres Fenster beim Verschieben ruckeln, weil die IBL-Vorberechnung
    /// nie abgeholt wurde.
    pub fn poll_background(&mut self) {
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.poll_environment();
        self.poll_pick();
    }

    /// Wahr, sobald noch Arbeit im Hintergrund läuft, deren Ergebnis ins Bild gehört:
    /// Umgebungsbeleuchtung oder ein Picking-Ergebnis.
    pub fn work_pending(&self) -> bool {
        self.env_state.status().pending.is_some() || self.picker.pending.is_some()
    }

    /// Andere Umgebung anfordern. Die bisherige bleibt sichtbar, bis die neue
    /// vorberechnet ist; eine noch laufende ältere Anforderung wird verworfen.
    pub fn set_environment(&mut self, source: EnvironmentSource) {
        if let Some(generation) = self.env_state.request(source.clone()) {
            self.ibl_worker.request(generation, source);
        }
    }

    pub fn environment_status(&self) -> &EnvironmentStatus {
        self.env_state.status()
    }

    /// Meldungen seit dem letzten Aufruf (für `Notices`).
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    fn poll_environment(&mut self) {
        while let Some(finished) = self.ibl_worker.poll() {
            match self
                .env_state
                .complete(finished.generation, finished.result.is_ok())
            {
                Outcome::Show => {
                    if let Ok(data) = &finished.result {
                        self.environment = upload_environment(
                            &self.device,
                            &self.queue,
                            &self.lighting_layout,
                            &self.lighting_buffer,
                            &self.env_sampler,
                            &self.shadow,
                            data,
                        );
                    }
                }
                Outcome::Stale => {}
                Outcome::Failed { fallback } => {
                    let error = finished.result.err().unwrap_or_default();
                    let name = finished.source.display_name();
                    let text = match fallback {
                        Some(fallback) => {
                            self.set_environment(fallback);
                            crate::i18n::tr().hdri_fallback(&name, &error)
                        }
                        None => crate::i18n::tr().hdri_failed(&name, &error),
                    };
                    self.notices.push(text);
                }
            }
        }
    }

    /// Holt ein fertiges Picking-Ergebnis ab. Blockiert nie.
    fn poll_pick(&mut self) {
        let Some(receiver) = &self.picker.pending else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(())) => {
                if let Ok(view) = self.picker.buffer.get_mapped_range(..4) {
                    self.picker.last =
                        u32::from_le_bytes([view[0], view[1], view[2], view[3]]) & !ID_SELECTED_BIT;
                }
                self.picker.buffer.unmap();
                self.picker.pending = None;
            }
            Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                self.picker.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Fertig dekodierte Texturen hochladen und den Material-Slots zuweisen.
    fn poll_textures(&mut self, tab: &mut Tab) {
        let mut i = 0;
        while i < tab.texture_jobs.len() {
            let Some(result) = tab.texture_jobs[i].poll() else {
                i += 1;
                continue;
            };
            let job = tab.texture_jobs.remove(i);
            let file_name = job
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match result {
                Ok(decoded) => {
                    // Vor dem Upload prüfen, statt einen wgpu-Validierungsfehler zu kassieren.
                    let max_size = self.device.limits().max_texture_dimension_2d;
                    if decoded.width > max_size || decoded.height > max_size {
                        tab.notices.push(crate::i18n::tr().texture_over_gpu_limit(
                            &file_name,
                            decoded.width,
                            decoded.height,
                            max_size,
                        ));
                        continue;
                    }
                    let handle = self.texture_store.upload(
                        &self.device,
                        &self.queue,
                        &decoded,
                        job.path.clone(),
                    );
                    if let Some(slot) = tab.materials.get_mut(job.material.0 as usize) {
                        slot.set(
                            job.channel,
                            SlotTexture {
                                handle,
                                path: job.path,
                                size: [decoded.width, decoded.height],
                            },
                        );
                        tab.materials_version += 1;
                    }
                }
                Err(error) => tab.notices.push(format!("{file_name}: {error}")),
            }
        }
    }

    /// Startet bzw. pollt die lazy Analysen der eingeschalteten Anzeige-Modi und lädt
    /// fertige Ergebnisse auf die GPU.
    fn advance_analyses(&self, tab: &mut Tab) {
        let Some(scene) = tab.scene_arc() else {
            return;
        };
        let uv_space = tab.uv_space_active();
        let Some(gpu) = tab.gpu.as_mut() else {
            return;
        };
        // Eine frisch hochgeladene Szene (Variantenwechsel) beginnt bei Version 0 und
        // holt das Overlay hier nach.
        if gpu.plugin_lines_version != tab.plugin_lines_version {
            gpu.set_plugin_lines(&self.device, &tab.plugin_lines, tab.plugin_lines_version);
        }
        // Die UV-Ansicht zeichnet dieselben Kanten, auch bei ausgeschaltetem Show Wire.
        if tab.view_modes.wire.is_on() || uv_space {
            let scene = Arc::clone(&scene);
            if let Some(edges) = tab
                .wire_edges
                .advance(|| AnalysisJob::spawn("wire", scene, analysis::wire_edges))
            {
                gpu.set_edges(&self.device, &edges);
            }
        }
        if tab.view_modes.split_normals {
            if let Some(lines) = tab
                .normal_lines
                .advance(|| AnalysisJob::spawn("normals", scene, analysis::normal_lines))
            {
                log::info!(
                    "Split-Normalen: {} von {} Vertices gesplittet",
                    lines.split_count,
                    lines.vertices.len() / 2
                );
                gpu.set_normal_lines(&self.device, &lines);
            }
        }
    }

    /// Pipeline der Normalen-Anzeige: wie die Linien-Pipeline, nur mit dem Vertex-Layout
    /// samt Versatz zur Spitze (`vs_normals`). Erst beim ersten Bedarf gebaut.
    fn create_normals_pipeline(&self) -> wgpu::RenderPipeline {
        let started = std::time::Instant::now();
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("normals pipeline"),
                layout: Some(&self.camera_only_layout),
                vertex: wgpu::VertexState {
                    module: &self.lines_shader,
                    entry_point: Some("vs_normals"),
                    buffers: &[Some(gpu_scene::NORMAL_LAYOUT)],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &self.lines_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::LineList,
                    ..Default::default()
                },
                // Wie alle Overlays: gegen die Tiefe testen, sie nicht schreiben.
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: MSAA_SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            });
        log::info!(
            "Normalen: Pipeline in {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        pipeline
    }

    /// Rendert die Szene des Tabs in der gewünschten Pixelgröße und liefert die
    /// egui-Textur, in die gezeichnet wurde. `cursor` ist die Cursorposition in Pixeln
    /// des Viewports, wenn er gehovert wird; dann wird der ID-Pixel darunter gelesen und
    /// `tab.hovered` im nächsten Frame gesetzt.
    pub fn render(
        &mut self,
        tab: &mut Tab,
        size: [u32; 2],
        cursor: Option<[u32; 2]>,
    ) -> Option<egui::TextureId> {
        let scene = tab.scene_arc()?;
        // Map-Callbacks und andere GPU-Rückmeldungen einsammeln.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.poll_environment();
        self.poll_pick();
        self.poll_textures(tab);

        let size = [size[0].max(1), size[1].max(1)];
        self.ensure_target(size);

        // Hover aus dem letzten Picking-Ergebnis; ohne Cursor gibt es kein Hover.
        tab.hovered = match cursor {
            Some(_) if self.picker.last > 0 => {
                let id = MeshId(self.picker.last - 1);
                // Ein gerade verstecktes Mesh steht noch im letzten Picking-Ergebnis.
                scene
                    .mesh(id)
                    .map(|m| m.id)
                    .filter(|id| !tab.is_hidden(*id))
            }
            _ => None,
        };

        if tab.gpu.is_none() {
            tab.gpu = Some(GpuScene::upload(&self.device, &self.params_layout, &scene));
        }
        self.advance_analyses(tab);
        if tab.view_modes.split_normals && self.normals_pipeline.is_none() {
            self.normals_pipeline = Some(self.create_normals_pipeline());
        }
        if tab.uv_space_active() {
            return self.render_uv_space(tab, &scene, size, cursor);
        }
        {
            let (materials_version, materials) = (tab.materials_version, &tab.materials);
            let gpu = tab.gpu.as_mut()?;
            if gpu.materials_version != Some(materials_version) {
                gpu.material_bind_groups = materials
                    .iter()
                    .map(|m| {
                        material_bind_group(
                            &self.device,
                            &self.material_layout,
                            &self.material_sampler,
                            &self.defaults,
                            &self.texture_store,
                            m,
                        )
                    })
                    .collect();
                gpu.materials_version = Some(materials_version);
            }
        }
        let gpu = tab.gpu.as_ref()?;

        let aspect = size[0] as f32 / size[1] as f32;
        let view = tab.camera.view();
        let projection = tab.camera.projection(aspect);
        let view_proj = projection * view;
        self.queue.write_buffer(
            &self.camera_buffer,
            0,
            bytemuck::bytes_of(&CameraUniform {
                view_proj: view_proj.to_cols_array_2d(),
                eye: tab.camera.eye().extend(1.0).to_array(),
                light: [
                    tab.light_yaw,
                    tab.view_modes.checker_tiles as f32,
                    self.normal_length,
                    0.0,
                ],
                modes: [
                    tab.view_modes.uv_checker as u32,
                    tab.view_modes.normal_map_shade as u32,
                    tab.view_modes.shadows as u32,
                    tab.view_modes.ssao as u32,
                ],
                wire_color: self.wire_color,
            }),
        );

        // SSAO-Radius skaliert mit der Szene, damit kleine und große Assets gleich
        // aussehen; die Matrizen rekonstruieren View-Space-Positionen aus der Tiefe.
        let scene_radius = if scene.bounds.is_empty() {
            1.0
        } else {
            ((scene.bounds.max - scene.bounds.min).length() * 0.5).max(1e-3)
        };
        self.queue.write_buffer(
            &self.ssao_buffer,
            0,
            bytemuck::bytes_of(&SsaoUniform {
                view: view.to_cols_array_2d(),
                proj: projection.to_cols_array_2d(),
                inv_proj: projection.inverse().to_cols_array_2d(),
                params: [
                    scene_radius * SSAO_RADIUS_FRACTION,
                    scene_radius * SSAO_RADIUS_FRACTION * SSAO_BIAS_FRACTION,
                    SSAO_INTENSITY,
                    0.0,
                ],
            }),
        );

        // Key Light auf die Szene passen; Matrix und Texelgröße an beide Pässe.
        let (shadow_view_proj, shadow_texel) = key_light_matrix(&scene.bounds, tab.light_yaw);
        self.queue.write_buffer(
            &self.shadow.buffer,
            0,
            bytemuck::bytes_of(&ShadowUniform {
                view_proj: shadow_view_proj.to_cols_array_2d(),
            }),
        );
        self.queue.write_buffer(
            &self.lighting_buffer,
            std::mem::offset_of!(LightingUniform, shadow_view_proj) as u64,
            bytemuck::cast_slice(&[shadow_view_proj.to_cols_array_2d()]),
        );
        self.queue.write_buffer(
            &self.lighting_buffer,
            std::mem::offset_of!(LightingUniform, shadow_params) as u64,
            bytemuck::bytes_of(&[shadow_texel, SHADOW_SIZE as f32, 0.0, 0.0]),
        );

        // Alle Draw-Parameter in einem Rutsch, ein einziger Upload pro Frame.
        let params: Vec<MeshParams> = gpu
            .draws
            .iter()
            .map(|draw| {
                let mut flags = 0;
                if tab.selection.contains(draw.id) {
                    flags |= MeshParams::FLAG_SELECTED;
                }
                if tab.hovered == Some(draw.id) {
                    flags |= MeshParams::FLAG_HOVERED;
                }
                MeshParams {
                    tint: [1.0; 4],
                    flags: [flags, draw.material.0, draw.id.0 + 1, 0],
                }
            })
            .collect();
        if !params.is_empty() {
            self.queue
                .write_buffer(&gpu.params, 0, bytemuck::cast_slice(&params));
        }
        self.queue.write_buffer(
            &self.outline_buffer,
            0,
            bytemuck::bytes_of(&OutlineUniform {
                hovered: tab.hovered.map(|id| id.0 + 1).unwrap_or(0),
                _pad: [0; 3],
            }),
        );

        // Versteckte Meshes fehlen in jedem Pass: kein Bild, kein Schatten, keine ID
        // (also weder Picking noch Outline noch SSAO), kein Wire, keine Normalen.
        let hidden_draw = |id: MeshId| tab.is_hidden(id);
        let hidden_mesh =
            |index: usize| scene.meshes.get(index).is_some_and(|m| tab.is_hidden(m.id));
        let hidden_mesh: Option<&dyn Fn(usize) -> bool> = tab
            .any_hidden()
            .then_some(&hidden_mesh as &dyn Fn(usize) -> bool);

        // Nach ensure_target garantiert vorhanden.
        let target = self.target.as_ref()?;

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport encoder"),
            });

        // Pass 0: Shadow Map aus Sicht des Key Lights, nur wenn der Modus an ist.
        if tab.view_modes.shadows {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.shadow.pipeline);
            pass.set_bind_group(0, &self.shadow.bind_group, &[]);
            draw_scene(&mut pass, gpu, &hidden_draw, None);
        }

        // Pass 1: Mesh-IDs und Welt-Normalen, ohne MSAA, eigener Depth-Buffer. Liegt vor
        // dem PBR-Pass, weil SSAO seine Tiefe und Normalen braucht.
        let id_view = target.id_texture.create_view(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("id pass"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &id_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &target.normal_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.id_depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.id_pipeline);
            pass.set_bind_group(0, &target.camera_bind_group, &[]);
            pass.set_bind_group(1, &gpu.bind_group, &[]);
            draw_scene(&mut pass, gpu, &hidden_draw, None);
        }

        // Pass 2 + 3: SSAO und Blur, nur wenn der Modus an ist (der Shader ignoriert das
        // Bild sonst, es darf also veraltet sein).
        if tab.view_modes.ssao {
            let fullscreen = |encoder: &mut wgpu::CommandEncoder,
                              label,
                              view: &wgpu::TextureView,
                              pipeline: &wgpu::RenderPipeline,
                              bind_group: &wgpu::BindGroup| {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..3, 0..1);
            };
            fullscreen(
                &mut encoder,
                "ssao pass",
                &target.ao_raw_view,
                &self.ssao_pipeline,
                &target.ssao_bind_group,
            );
            fullscreen(
                &mut encoder,
                "ssao blur pass",
                &target.ao_view,
                &self.blur_pipeline,
                &target.blur_bind_group,
            );
        }

        // Pass 4: PBR mit MSAA plus Overlays, Resolve in die egui-Textur.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pbr pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.msaa_view,
                    depth_slice: None,
                    resolve_target: Some(&target.resolve_view),
                    ops: wgpu::Operations {
                        // Transparent: der Gradient-Hintergrund kommt von egui unter der
                        // Textur, damit ihn kein Render-Pass bezahlen muss.
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pbr_pipeline);
            pass.set_bind_group(0, &target.camera_bind_group, &[]);
            pass.set_bind_group(1, &gpu.bind_group, &[]);
            pass.set_bind_group(2, &self.environment.bind_group, &[]);
            draw_scene(&mut pass, gpu, &hidden_draw, Some(&self.default_material));

            let wire_edges = match tab.view_modes.wire {
                crate::tab::WireMode::Off => None,
                // Ohne Polygon-Information (glTF) ist die Polygonliste leer: dann die
                // Triangulierung zeigen, statt nichts.
                crate::tab::WireMode::Polygons => gpu.polygon_edges.as_ref().or(gpu.edges.as_ref()),
                crate::tab::WireMode::Triangles => gpu.edges.as_ref(),
            };
            {
                if let Some(edges) = wire_edges {
                    pass.set_pipeline(&self.wire_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_index_buffer(edges.buffer.slice(..), wgpu::IndexFormat::Uint32);
                    for range in edges.visible_ranges(hidden_mesh) {
                        pass.draw_indexed(range, 0, 0..1);
                    }
                }
            }
            if tab.view_modes.split_normals {
                if let (Some(lines), Some(pipeline)) = (&gpu.normal_lines, &self.normals_pipeline) {
                    pass.set_pipeline(pipeline);
                    pass.set_vertex_buffer(0, lines.buffer.slice(..));
                    for range in lines.visible_ranges(hidden_mesh) {
                        pass.draw(range, 0..1);
                    }
                }
            }
            if let Some(lines) = &gpu.plugin_lines {
                pass.set_pipeline(&self.lines_pipeline);
                pass.set_vertex_buffer(0, lines.buffer.slice(..));
                pass.draw(0..lines.count, 0..1);
            }
        }

        // Pass 5: Outline über das aufgelöste Bild, nur wenn es etwas zu zeigen gibt.
        if tab.hovered.is_some() || !tab.selection.is_empty() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("outline pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.resolve_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&self.outline_pipeline);
            pass.set_bind_group(0, &target.outline_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // Picking: den ID-Pixel unter dem Cursor kopieren, wenn keine Anfrage läuft.
        let requested = self.picker.request(
            &mut encoder,
            &target.id_texture,
            size,
            cursor,
            view_proj.to_cols_array_2d(),
            tab.visibility_version,
        );
        self.queue.submit(Some(encoder.finish()));
        self.picker.after_submit(requested, cursor.is_some());

        Some(target.texture_id)
    }

    /// Legt alle Targets in der gewünschten Größe an, falls sich diese geändert hat,
    /// und registriert die Resolve-Textur bei egui.
    fn ensure_target(&mut self, size: [u32; 2]) {
        if matches!(&self.target, Some(t) if t.size == size) {
            return;
        }

        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let texture = |label, format, samples, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent,
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let msaa = texture(
            "viewport msaa",
            COLOR_FORMAT,
            MSAA_SAMPLES,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        // Der Render-Pass schreibt in die sRGB-Sicht (die Hardware kodiert), egui bekommt
        // dieselben Bytes als `Rgba8Unorm`-Sicht: egui 0.36 tastet Texturen roh ab und
        // erwartet Gamma-Werte. Eine sRGB-Sicht würde egui linearisierte Werte liefern,
        // die es als Gamma weiterreicht — das Bild wäre dunkel und übersättigt.
        let resolve = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewport resolve"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
        });
        let depth = texture(
            "viewport depth",
            DEPTH_FORMAT,
            MSAA_SAMPLES,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let id_texture = texture(
            "viewport ids",
            ID_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let id_depth = texture(
            "viewport id depth",
            DEPTH_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let normal = texture(
            "viewport normals",
            NORMAL_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let ao_raw = texture(
            "viewport ssao raw",
            AO_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let ao = texture(
            "viewport ssao",
            AO_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let msaa_view = msaa.create_view(&Default::default());
        let resolve_view = resolve.create_view(&Default::default());
        let egui_view = resolve.create_view(&wgpu::TextureViewDescriptor {
            label: Some("viewport egui view"),
            format: Some(wgpu::TextureFormat::Rgba8Unorm),
            ..Default::default()
        });
        let depth_view = depth.create_view(&Default::default());
        let id_depth_view = id_depth.create_view(&Default::default());
        let id_view = id_texture.create_view(&Default::default());
        let normal_view = normal.create_view(&Default::default());
        let ao_raw_view = ao_raw.create_view(&Default::default());
        let ao_view = ao.create_view(&Default::default());

        fn tex(view: &wgpu::TextureView, binding: u32) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }
        }
        let ssao_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssao bind group"),
            layout: &self.ssao_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.ssao_buffer.as_entire_binding(),
                },
                tex(&id_depth_view, 1),
                tex(&normal_view, 2),
            ],
        });
        let blur_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssao blur bind group"),
            layout: &self.blur_layout,
            entries: &[tex(&ao_raw_view, 0), tex(&id_depth_view, 1)],
        });
        let camera_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera bind group"),
            layout: &self.camera_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.camera_buffer.as_entire_binding(),
                },
                tex(&ao_view, 1),
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.screen_sampler),
                },
            ],
        });

        let outline_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("outline bind group"),
            layout: &self.outline_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&id_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.outline_buffer.as_entire_binding(),
                },
            ],
        });

        let mut egui_renderer = self.egui_renderer.write();
        let texture_id = match self.target.take() {
            // Die egui-TextureId bleibt über Größenänderungen stabil.
            Some(old) => {
                egui_renderer.update_egui_texture_from_wgpu_texture(
                    &self.device,
                    &egui_view,
                    wgpu::FilterMode::Linear,
                    old.texture_id,
                );
                old.texture_id
            }
            None => egui_renderer.register_native_texture(
                &self.device,
                &egui_view,
                wgpu::FilterMode::Linear,
            ),
        };

        self.target = Some(Target {
            size,
            msaa_view,
            resolve_view,
            depth_view,
            id_texture,
            id_depth_view,
            normal_view,
            ao_raw_view,
            ao_view,
            outline_bind_group,
            ssao_bind_group,
            blur_bind_group,
            camera_bind_group,
            texture_id,
        });
    }
}

/// Ein `draw_indexed` pro Material-Abschnitt; der Instance-Index ist der Schlüssel
/// in den Parameter-Buffer; Draws versteckter Meshes entfallen. Mit `fallback_material` wird Group 3 pro Materialwechsel
/// gesetzt (PBR-Pass), ohne bleibt sie unangetastet (ID-Pass).
fn draw_scene(
    pass: &mut wgpu::RenderPass<'_>,
    gpu: &GpuScene,
    hidden: &dyn Fn(MeshId) -> bool,
    fallback_material: Option<&wgpu::BindGroup>,
) {
    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    let mut bound_material = None;
    for (i, draw) in gpu.draws.iter().enumerate() {
        if hidden(draw.id) {
            continue;
        }
        if let Some(fallback) = fallback_material {
            if bound_material != Some(draw.material) {
                let group = gpu
                    .material_bind_groups
                    .get(draw.material.0 as usize)
                    .unwrap_or(fallback);
                pass.set_bind_group(3, group, &[]);
                bound_material = Some(draw.material);
            }
        }
        let i = i as u32;
        pass.draw_indexed(
            draw.first_index..draw.first_index + draw.index_count,
            draw.base_vertex,
            i..i + 1,
        );
    }
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// Bind-Group eines Materials: Flags-Uniform, drei Texturen (leere Slots bekommen die
/// 1×1-Standardtexturen) und der anisotrope Sampler.
fn material_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    defaults: &DefaultTextures,
    store: &TextureStore,
    material: &MaterialTextures,
) -> wgpu::BindGroup {
    /// (View, belegt, zweikanalige Normale)
    fn resolve<'a>(
        store: &'a TextureStore,
        material: &MaterialTextures,
        channel: Channel,
        default: &'a wgpu::TextureView,
    ) -> (&'a wgpu::TextureView, bool, bool) {
        material
            .handle(channel)
            .and_then(|h| store.get(h))
            .map(|t| (&t.view, true, t.two_channel_normal))
            .unwrap_or((default, false, false))
    }
    let (base, has_base, _) = resolve(store, material, Channel::BaseColor, &defaults.white);
    let (normal, has_normal, two_channel) =
        resolve(store, material, Channel::Normal, &defaults.flat_normal);
    let (mask, has_mask, _) = resolve(store, material, Channel::Mask, &defaults.mask);

    let mut flags = 0u32;
    if has_base {
        flags |= 1;
    }
    if has_normal {
        flags |= 2;
    }
    if has_mask {
        flags |= 4;
    }
    if material.normal_directx {
        flags |= 8;
    }
    if two_channel {
        flags |= 16;
    }

    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("material uniform"),
        contents: bytemuck::bytes_of(&MaterialUniform {
            flags: [flags, 0, 0, 0],
        }),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("material bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(base),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(normal),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(mask),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// Weißabgleich und Belichtung einer Umgebung, pro Kanal (rgb, w unbenutzt).
///
/// 1. **Mittelwert:** jeder Kanal auf dieselbe mittlere Radiance (`ENV_TARGET_MEAN`):
///    gleiche Belichtung für jede Umgebung — und **Weißabgleich**, damit ein warmes HDRI das
///    Asset nicht einfärbt. Ein Prüfwerkzeug zeigt die Farbe der Textur, nicht die der
///    Lampen. Der SH-Grundterm ist das Integral der Radiance: sh[0] = π · L00,
///    L00 = 0.282095 · 4π · mittlere Radiance.
/// 2. **Spitze begrenzen:** Bei gleichem Mittelwert konzentriert ein Sonnen-HDRI sein Licht
///    auf eine Richtung; nach oben zeigende Flächen bekämen das 2,4-Fache des Studios
///    (gemessen: meadow E/π = 2,78 gegen 1,18) und brennen aus. Deshalb wird die hellste
///    diffuse Richtung auf `ENV_PEAK_IRRADIANCE` gedeckelt — den Wert des eingebauten
///    Studios, das damit exakt unverändert bleibt (Test `builtin_studio_is_not_damped`).
fn environment_scale(sh: &[[f32; 4]; 9]) -> [f32; 4] {
    let mut env_scale = [0.0f32; 4];
    for c in 0..3 {
        let mean = sh[0][c] / std::f32::consts::PI / (0.282_095 * 4.0 * std::f32::consts::PI);
        env_scale[c] = if mean > 1e-6 {
            ENV_INTENSITY * (ENV_TARGET_MEAN / mean).clamp(0.01, 100.0)
        } else {
            0.0
        };
    }
    let peak = ibl::peak_irradiance(sh, [env_scale[0], env_scale[1], env_scale[2]]);
    if peak > ENV_PEAK_IRRADIANCE {
        let damp = ENV_PEAK_IRRADIANCE / peak;
        for scale in &mut env_scale[..3] {
            *scale *= damp;
        }
    }
    env_scale
}

/// Lädt SH-Koeffizienten in das Lighting-Uniform und die Cubemap-Mips in eine
/// Textur; liefert die fertige Bind-Group.
fn upload_environment(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    lighting_buffer: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    shadow: &ShadowMap,
    data: &IblData,
) -> EnvironmentGpu {
    let mip_count = data.mips.len() as u32;
    let base_size = data.mips.first().map(|m| m.size).unwrap_or(1);

    let env_scale = environment_scale(&data.sh);

    // Nur die Umgebungsfelder schreiben; Schatten-Matrix und -Parameter kommen pro
    // Frame aus `render` und dürfen hier nicht überschrieben werden.
    queue.write_buffer(
        lighting_buffer,
        0,
        &bytemuck::bytes_of(&LightingUniform {
            sh: data.sh,
            params: [mip_count as f32, EXPOSURE, 0.0, 0.0],
            env_scale,
            shadow_view_proj: [[0.0; 4]; 4],
            shadow_params: [0.0; 4],
        })[..std::mem::offset_of!(LightingUniform, shadow_view_proj)],
    );

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("environment specular"),
        size: wgpu::Extent3d {
            width: base_size,
            height: base_size,
            depth_or_array_layers: 6,
        },
        mip_level_count: mip_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: ENV_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    for (level, mip) in data.mips.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&mip.data),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                // RGBA16F = 8 Byte pro Texel
                bytes_per_row: Some(mip.size * 8),
                rows_per_image: Some(mip.size),
            },
            wgpu::Extent3d {
                width: mip.size,
                height: mip.size,
                depth_or_array_layers: 6,
            },
        );
    }

    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("environment cube view"),
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("lighting bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: lighting_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&shadow.view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&shadow.sampler),
            },
        ],
    });

    EnvironmentGpu {
        _texture: texture,
        bind_group,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_environment_is_damped_to_the_studio_peak() {
        // Gleichförmig: Spitze = Mittelwert = 0,75, keine Dämpfung.
        let flat = ibl::Environment {
            width: 64,
            height: 32,
            pixels: vec![Vec3::splat(2.0); 64 * 32],
        };
        let scale = environment_scale(&ibl::irradiance_sh9(&flat));
        assert!((scale[0] * 2.0 - ENV_TARGET_MEAN).abs() < 0.02, "{scale:?}");

        // Kleine, sehr helle Sonne im Zenit: Spitze wird auf die Obergrenze gedeckelt,
        // der Weißabgleich (gleiche Faktoren je Kanal bei grauem Licht) bleibt.
        let mut sun = flat;
        for x in 0..64 {
            for y in 0..3 {
                sun.pixels[y * 64 + x] = Vec3::splat(400.0);
            }
        }
        let sh = ibl::irradiance_sh9(&sun);
        let scale = environment_scale(&sh);
        let peak = ibl::peak_irradiance(&sh, [scale[0], scale[1], scale[2]]);
        assert!((peak - ENV_PEAK_IRRADIANCE).abs() < 1e-3, "{peak}");
        assert!((scale[0] - scale[2]).abs() < 1e-6);
    }

    #[test]
    fn key_light_matrix_orders_depth_along_the_light() {
        let bounds = crate::scene::Aabb {
            min: Vec3::new(-1.5, 0.0, -1.5),
            max: Vec3::new(1.5, 1.0, 1.5),
        };
        let (m, texel) = key_light_matrix(&bounds, 0.0);
        let dir = Vec3::new(-0.6, 0.8, 0.7).normalize();
        let occluder = Vec3::new(1.0, 0.5, 0.0);
        let receiver = occluder - dir * 0.6;
        let p = |v: Vec3| {
            let c = m * v.extend(1.0);
            c.truncate() / c.w
        };
        let (a, b) = (p(occluder), p(receiver));
        eprintln!("occluder {a} receiver {b} texel {texel}");
        assert!((a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4);
        assert!(a.z < b.z, "Verdecker muss näher am Licht liegen");
        assert!(a.z > 0.0 && b.z < 1.0);
    }
}
