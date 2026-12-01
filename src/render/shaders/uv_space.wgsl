// UV-Space-Ansicht: die UV-Fläche in 2D statt der Szene in 3D. Die UV-Koordinate eines
// Vertex ist hier seine Position; gezeichnet werden Hintergrund (Raster, Einheitsquadrat,
// optional der Checker), die Dreiecke als halbtransparente Füllung und die Kanten als
// Line-List über die Wire-Kantenlisten. Ein vierter Einstieg schreibt Mesh-IDs für das
// Picking — derselbe ID-Buffer und derselbe Picker wie in 3D.
//
// Group 0: Abbildung UV → Clip · Group 1: Parameter aller Draw-Calls (wie im PBR-Pass).

struct UvView {
    // Clip = UV * xy + zw. Das Vorzeichen von y steckt in der Skalierung: Der UV-Ursprung
    // liegt oben links, v wächst nach unten.
    transform: vec4<f32>,
    // xy = Größe des Targets in Pixeln, z = Checker-Kacheln je UV-Einheit
    viewport: vec4<f32>,
    // x = Checker als Hintergrund des Einheitsquadrats
    flags: vec4<u32>,
};

struct MeshParams {
    tint: vec4<f32>,
    // x: Bit 0 = selektiert, Bit 1 = gehovert · y: Material-ID · z: Mesh-ID + 1
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> view: UvView;
@group(1) @binding(0) var<storage, read> mesh_params: array<MeshParams>;

const SELECTED_COLOR: vec3<f32> = vec3<f32>(1.0, 0.55, 0.15);
const HOVERED_COLOR: vec3<f32> = vec3<f32>(0.4, 0.75, 1.0);

fn uv_to_clip(uv: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(uv * view.transform.xy + view.transform.zw, 0.0, 1.0);
}

// Wie `checkers_filtered` in `pbr.wgsl`, nur mit vorgegebener Filterbreite: Hier ist die
// Abbildung affin, die Breite eines Pixels in UV also überall gleich.
fn checkers_filtered(p: vec2<f32>, width: vec2<f32>) -> f32 {
    let w = width + 0.001;
    let i = 2.0 * (abs(fract((p - 0.5 * w) * 0.5) - 0.5) - abs(fract((p + 0.5 * w) * 0.5) - 0.5)) / w;
    return 0.5 - 0.5 * i.x * i.y;
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> vec3<f32> {
    let k = vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0);
    let p = abs(fract(vec3<f32>(h) + k) * 6.0 - vec3<f32>(3.0));
    return v * mix(vec3<f32>(1.0), clamp(p - vec3<f32>(1.0), vec3<f32>(0.0), vec3<f32>(1.0)), s);
}

// Dieselbe Farbe wie der Checker in 3D und der Farbchip der Material-Karte.
fn material_color(material_id: u32) -> vec3<f32> {
    let hue = fract(f32(material_id) * 0.61803398875 + 0.1);
    return hsv_to_rgb(hue, 0.6, 0.95);
}

// --- Hintergrund ------------------------------------------------------------------

struct BackgroundOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_background(@builtin(vertex_index) index: u32) -> BackgroundOut {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: BackgroundOut;
    out.ndc = corner * 2.0 - 1.0;
    out.clip = vec4<f32>(out.ndc, 0.0, 1.0);
    return out;
}

// Deckung einer ein Pixel breiten Rasterlinie im Abstand `step`. Liegen die Linien
// dichter als ein paar Pixel, blendet die Stufe aus, statt das Bild zuzustreichen.
fn grid_line(uv: vec2<f32>, step: f32, pixel: vec2<f32>) -> f32 {
    let distance = abs(fract(uv / step + 0.5) - 0.5) * step / pixel;
    let line = 1.0 - clamp(min(distance.x, distance.y), 0.0, 1.0);
    let spacing = step / max(pixel.x, pixel.y);
    return line * clamp((spacing - 6.0) / 10.0, 0.0, 1.0);
}

@fragment
fn fs_background(in: BackgroundOut) -> @location(0) vec4<f32> {
    let uv = (in.ndc - view.transform.zw) / view.transform.xy;
    // Breite eines Pixels in UV-Einheiten.
    let pixel = abs(2.0 / (view.viewport.xy * view.transform.xy));
    // Vorzeichenbehafteter Abstand zum Rand des Einheitsquadrats in Pixeln, innen negativ.
    let to_edge = (abs(uv - vec2<f32>(0.5)) - vec2<f32>(0.5)) / pixel;
    let edge_distance = max(to_edge.x, to_edge.y);
    let inside = edge_distance <= 0.0;
    let checker_on = view.flags.x != 0u;

    let tiles = view.viewport.z;
    let checker = checkers_filtered(uv * tiles, pixel * tiles);

    var color = vec3<f32>(0.016);
    if inside {
        color = vec3<f32>(0.04);
    }
    if inside && checker_on {
        color = mix(vec3<f32>(0.025), vec3<f32>(0.17), checker);
    }
    // Das feine Raster würde mit dem Checker konkurrieren; die ganzen Zahlen bleiben.
    let fine = select(1.0, 0.0, checker_on);
    color = mix(color, vec3<f32>(0.075), grid_line(uv, 0.01, pixel) * fine);
    color = mix(color, vec3<f32>(0.11), grid_line(uv, 0.1, pixel) * fine);
    color = mix(color, vec3<f32>(0.2), grid_line(uv, 1.0, pixel));
    let border = 1.0 - clamp(abs(edge_distance) - 0.5, 0.0, 1.0);
    color = mix(color, vec3<f32>(0.55), border);
    return vec4<f32>(color, 1.0);
}

// --- Meshes -----------------------------------------------------------------------

struct FillIn {
    @builtin(instance_index) instance: u32,
    @location(2) uv: vec2<f32>,
};

struct LineIn {
    @location(2) uv: vec2<f32>,
    // Index des ersten Draw-Calls des Meshes, zu dem der Vertex gehört: Die Kantenliste
    // gilt für die ganze Szene und kennt keine Draw-Calls.
    @location(4) draw: u32,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) draw: u32,
};

@vertex
fn vs_fill(in: FillIn) -> MeshOut {
    var out: MeshOut;
    out.clip = uv_to_clip(in.uv);
    out.draw = in.instance;
    return out;
}

@vertex
fn vs_line(in: LineIn) -> MeshOut {
    var out: MeshOut;
    out.clip = uv_to_clip(in.uv);
    out.draw = in.draw;
    return out;
}

@fragment
fn fs_fill(in: MeshOut) -> @location(0) vec4<f32> {
    let params = mesh_params[in.draw];
    var color = vec4<f32>(material_color(params.flags.y), 0.28);
    if (params.flags.x & 1u) != 0u {
        color = vec4<f32>(SELECTED_COLOR, 0.5);
    } else if (params.flags.x & 2u) != 0u {
        color = vec4<f32>(HOVERED_COLOR, 0.4);
    }
    return color;
}

@fragment
fn fs_line(in: MeshOut) -> @location(0) vec4<f32> {
    let params = mesh_params[in.draw];
    var color = vec4<f32>(mix(material_color(params.flags.y), vec3<f32>(1.0), 0.45), 0.8);
    if (params.flags.x & 1u) != 0u {
        color = vec4<f32>(mix(SELECTED_COLOR, vec3<f32>(1.0), 0.15), 1.0);
    } else if (params.flags.x & 2u) != 0u {
        color = vec4<f32>(mix(HOVERED_COLOR, vec3<f32>(1.0), 0.15), 1.0);
    }
    return color;
}

@fragment
fn fs_id(in: MeshOut) -> @location(0) u32 {
    return mesh_params[in.draw].flags.z;
}
