// 4×4-Box-Blur über das rohe SSAO-Bild — genau die Kachelgröße des Rotationsmusters,
// damit aus dem Muster eine glatte Verdeckung wird. Tiefenbewusst: Nachbarn mit deutlich
// anderer Tiefe fließen nicht ein, sonst bluten dunkle Ränder über Silhouetten.

@group(0) @binding(0) var ao_tex: texture_2d<f32>;
@group(0) @binding(1) var depth_tex: texture_depth_2d;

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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(ao_tex));
    let center = vec2<i32>(in.clip.xy);
    let center_depth = textureLoad(depth_tex, center, 0);
    var sum = 0.0;
    var weight = 0.0;
    for (var y = -2; y <= 1; y++) {
        for (var x = -2; x <= 1; x++) {
            let p = clamp(center + vec2<i32>(x, y), vec2<i32>(0), dims - 1);
            let d = textureLoad(depth_tex, p, 0);
            // Relative Tiefendifferenz; die Hardware-Tiefe ist nichtlinear, deshalb
            // großzügig.
            let w = select(0.0, 1.0, abs(d - center_depth) < 0.002);
            sum += textureLoad(ao_tex, p, 0).r * w;
            weight += w;
        }
    }
    if weight <= 0.0 {
        return vec4<f32>(textureLoad(ao_tex, center, 0).r);
    }
    return vec4<f32>(sum / weight);
}
