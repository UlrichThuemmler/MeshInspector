// Show Wire: Kanten der Szene als Line-List über dem Shading. Nutzt den normalen
// Vertex-Buffer und einen eigenen Kanten-Index-Buffer.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    light: vec4<f32>,
    modes: vec4<u32>,
    // Kantenfarbe aus den Einstellungen, linear RGB + Alpha (Blending wie bisher).
    wire_color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;

struct VsIn {
    @location(0) position: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> @builtin(position) vec4<f32> {
    // Minimal zur Kamera ziehen, damit die Linie über der Fläche liegt, auf der sie
    // sitzt — ein Depth-Bias, der bei jeder Szenengröße gleich wirkt.
    let to_eye = camera.eye.xyz - in.position;
    let pulled = in.position + to_eye * 0.002;
    return camera.view_proj * vec4<f32>(pulled, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return camera.wire_color;
}
