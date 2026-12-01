// ID-Pass: schreibt pro Pixel die Mesh-ID (+1, 0 = Hintergrund) in ein R32Uint-Target
// und die Welt-Normale (0..1 kodiert) in ein zweites Attachment für SSAO.
// Grundlage für Picking (Pixel unter dem Cursor), Outline (Kanten im ID-Bild) und SSAO.
// Gleiche Bind-Groups 0 und 1 wie der PBR-Pass, gleicher Vertex-Buffer.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    light: vec4<f32>,
    modes: vec4<u32>,
};

struct MeshParams {
    tint: vec4<f32>,
    // z = Mesh-ID + 1
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<storage, read> mesh_params: array<MeshParams>;

struct VsIn {
    @builtin(instance_index) instance: u32,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) id: u32,
    @location(1) normal: vec3<f32>,
};

struct FsOut {
    @location(0) id: u32,
    @location(1) normal: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = camera.view_proj * vec4<f32>(in.position, 1.0);
    // Bit 31 markiert selektierte Meshes; die Outline liest es, das Picking maskiert es.
    let flags = mesh_params[in.instance].flags;
    out.id = flags.z | ((flags.x & 1u) << 31u);
    out.normal = in.normal;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> FsOut {
    var out: FsOut;
    out.id = in.id;
    out.normal = vec4<f32>(normalize(in.normal) * 0.5 + 0.5, 1.0);
    return out;
}
