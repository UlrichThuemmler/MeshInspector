// Platzhalter-Shading für Phase 2: graues Material, analytisches 3-Punkt-Rig.
// Wird in Phase 3 durch den PBR-Shader mit IBL ersetzt. Die Bind-Group-Struktur
// bleibt dabei gleich: Group 0 Kamera, Group 1 Parameter aller Draw-Calls der Szene.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x = Drehung des Licht-Rigs um Y in Radiant
    light: vec4<f32>,
};

struct MeshParams {
    tint: vec4<f32>,
    // x: Bit 0 = selektiert, Bit 1 = gehovert · y: Material-ID
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
// Ein Eintrag pro Draw-Call, adressiert über den Instance-Index.
@group(1) @binding(0) var<storage, read> mesh_params: array<MeshParams>;

struct VsIn {
    @builtin(instance_index) instance: u32,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) @interpolate(flat) draw: u32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = camera.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.normal = in.normal;
    out.uv = in.uv;
    out.tangent = in.tangent;
    out.draw = in.instance;
    return out;
}

fn rotate_y(v: vec3<f32>, angle: f32) -> vec3<f32> {
    let s = sin(angle);
    let c = cos(angle);
    return vec3<f32>(c * v.x + s * v.z, v.y, -s * v.x + c * v.z);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let params = mesh_params[in.draw];
    let n = normalize(in.normal);
    let v = normalize(camera.eye.xyz - in.world_pos);
    let yaw = camera.light.x;

    // Studio-Rig: Key vorne-oben-links, Fill rechts und flacher, Rim von hinten.
    let key_dir = rotate_y(normalize(vec3<f32>(-0.6, 0.8, 0.7)), yaw);
    let fill_dir = rotate_y(normalize(vec3<f32>(0.8, 0.3, 0.4)), yaw);
    let rim_dir = rotate_y(normalize(vec3<f32>(0.2, 0.4, -0.9)), yaw);

    let key_color = vec3<f32>(1.0, 0.97, 0.92) * 1.0;
    let fill_color = vec3<f32>(0.85, 0.9, 1.0) * 0.35;
    let rim_color = vec3<f32>(1.0, 1.0, 1.0) * 0.5;

    var albedo = vec3<f32>(0.6) * params.tint.rgb;
    let selected = (params.flags.x & 1u) != 0u;
    let hovered = (params.flags.x & 2u) != 0u;
    if selected {
        albedo = mix(albedo, vec3<f32>(1.0, 0.55, 0.15), 0.35);
    } else if hovered {
        albedo = mix(albedo, vec3<f32>(0.4, 0.75, 1.0), 0.2);
    }

    var color = albedo * 0.08;
    color += albedo * key_color * max(dot(n, key_dir), 0.0);
    color += albedo * fill_color * max(dot(n, fill_dir), 0.0);
    color += albedo * rim_color * pow(max(dot(n, rim_dir), 0.0), 2.0);

    let h = normalize(key_dir + v);
    color += vec3<f32>(0.25) * pow(max(dot(n, h), 0.0), 48.0);

    // Das Target ist sRGB, die Hardware übernimmt die Kodierung.
    return vec4<f32>(color, 1.0);
}
