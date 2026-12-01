// SSAO: Hemisphären-Sampling im View-Space gegen die 1x-Tiefe des ID-Passes, Normalen
// aus dessen zweitem Attachment. Ergebnis ist ein R8-Faktor (1 = frei), der im PBR-Pass
// nur die Umgebung dämpft — wie die AO-Textur. Ein 4×4-Rotationsmuster pro Pixel wird
// vom Blur-Pass (`ssao_blur.wgsl`) wieder geglättet.

struct Ssao {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    inv_proj: mat4x4<f32>,
    // x = Radius (Welt), y = Bias (Welt), z = Intensität (Exponent)
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> ssao: Ssao;
@group(0) @binding(1) var depth_tex: texture_depth_2d;
@group(0) @binding(2) var normal_tex: texture_2d<f32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    var out: VsOut;
    let x = f32(i32(index & 1u) * 4 - 1);
    let y = f32(i32(index >> 1u) * 4 - 1);
    out.clip = vec4<f32>(x, y, 0.0, 1.0);
    return out;
}

const SAMPLES: u32 = 16u;
// Hemisphäre um +Z, dichter zur Mitte (quadratisch skaliert).
const KERNEL = array<vec3<f32>, 16>(
    vec3<f32>(-0.0878, 0.0074, 0.0473),
    vec3<f32>(-0.1014, 0.0017, 0.0209),
    vec3<f32>(-0.0168, -0.1091, 0.0288),
    vec3<f32>(-0.0277, 0.1199, 0.0468),
    vec3<f32>(0.0601, -0.0552, 0.1332),
    vec3<f32>(0.1189, -0.0477, 0.1374),
    vec3<f32>(0.0863, -0.0472, 0.2041),
    vec3<f32>(0.2015, 0.1362, 0.1224),
    vec3<f32>(0.0533, 0.0180, 0.3201),
    vec3<f32>(-0.3719, -0.0118, 0.0980),
    vec3<f32>(0.1700, 0.2673, 0.3218),
    vec3<f32>(0.1675, 0.1418, 0.4773),
    vec3<f32>(-0.3008, -0.1595, 0.5016),
    vec3<f32>(0.5106, -0.3108, 0.3528),
    vec3<f32>(-0.4998, -0.0282, 0.6099),
    vec3<f32>(0.4376, 0.0356, 0.7753),
);

// View-Space-Position aus Pixel und Tiefe (wgpu: Tiefe 0..1, Textur-Y nach unten).
fn view_position(pixel: vec2<f32>, depth: f32, size: vec2<f32>) -> vec3<f32> {
    let uv = pixel / size;
    let ndc = vec3<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth);
    let p = ssao.inv_proj * vec4<f32>(ndc, 1.0);
    return p.xyz / p.w;
}

// 4×4-Muster aus Drehwinkeln, wird vom Blur mit derselben Kachelgröße ausgemittelt.
fn rotation_vector(pixel: vec2<i32>) -> vec3<f32> {
    let cell = vec2<i32>(pixel.x & 3, pixel.y & 3);
    let index = f32(cell.y * 4 + cell.x);
    // Goldener Winkel streut die 16 Winkel gleichmäßig über den Kreis.
    let angle = index * 2.399963;
    return vec3<f32>(cos(angle), sin(angle), 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(depth_tex));
    let pixel = vec2<i32>(in.clip.xy);
    let depth = textureLoad(depth_tex, pixel, 0);
    if depth >= 1.0 {
        return vec4<f32>(1.0);
    }
    let p = view_position(in.clip.xy, depth, size);
    let n_world = textureLoad(normal_tex, pixel, 0).xyz * 2.0 - 1.0;
    var n = normalize((ssao.view * vec4<f32>(n_world, 0.0)).xyz);
    // Rückseiten (kein Culling): Normale zur Kamera drehen.
    if dot(n, p) > 0.0 {
        n = -n;
    }

    let radius = ssao.params.x;
    let bias = ssao.params.y;
    let rvec = rotation_vector(pixel);
    let t = normalize(rvec - n * dot(rvec, n));
    let b = cross(n, t);
    let tbn = mat3x3<f32>(t, b, n);

    var occlusion = 0.0;
    for (var i = 0u; i < SAMPLES; i++) {
        let s = p + tbn * KERNEL[i] * radius;
        let clip = ssao.proj * vec4<f32>(s, 1.0);
        let ndc = clip.xy / clip.w;
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
            continue;
        }
        let sample_pixel = vec2<i32>(uv * size);
        let scene_depth = textureLoad(depth_tex, sample_pixel, 0);
        let scene_z = view_position(uv * size, scene_depth, size).z;
        // Kamera blickt entlang −Z: Die Szene verdeckt das Sample, wenn sie näher liegt.
        let range = smoothstep(0.0, 1.0, radius / max(abs(p.z - scene_z), 1e-4));
        occlusion += select(0.0, 1.0, scene_z >= s.z + bias) * range;
    }
    let ao = 1.0 - occlusion / f32(SAMPLES);
    return vec4<f32>(pow(clamp(ao, 0.0, 1.0), ssao.params.z));
}
