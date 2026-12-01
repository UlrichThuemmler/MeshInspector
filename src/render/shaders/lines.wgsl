// Farbige Linien-Overlays (Vertex-Normalen). Eigener Vertex-Buffer mit Farbe pro Vertex.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    light: vec4<f32>,
    modes: vec4<u32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    // Leicht zur Kamera gezogen, damit der Linienfuß nicht in der Fläche versinkt.
    let to_eye = camera.eye.xyz - in.position;
    out.clip = camera.view_proj * vec4<f32>(in.position + to_eye * 0.001, 1.0);
    out.color = in.color;
    return out;
}

// Normalen-Anzeige: Fuß und Spitze tragen denselben Fußpunkt, die Spitze zusätzlich den
// Weg dorthin bei Standardlänge. `camera.light.z` ist der Faktor der Einstellung
// „Normalenlänge" — so folgt die Länge dem Schieberegler ohne neuen Vertex-Buffer.
struct NormalIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) offset: vec3<f32>,
};

@vertex
fn vs_normals(in: NormalIn) -> VsOut {
    var out: VsOut;
    let position = in.position + in.offset * camera.light.z;
    let to_eye = camera.eye.xyz - position;
    out.clip = camera.view_proj * vec4<f32>(position + to_eye * 0.001, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
