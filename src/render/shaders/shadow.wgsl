// Shadow-Pass: Tiefe der Szene aus Sicht des Key Lights (orthografisch, auf die
// Szenen-Bounds gepasst). Nur Positionen, kein Fragment-Shader — die Pipeline schreibt
// ausschließlich das Depth-Attachment. Gleicher Vertex-Buffer wie der PBR-Pass.

struct Shadow {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> shadow: Shadow;

struct VsIn {
    @location(0) position: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> @builtin(position) vec4<f32> {
    return shadow.view_proj * vec4<f32>(in.position, 1.0);
}
