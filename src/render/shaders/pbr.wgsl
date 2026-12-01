// PBR-Mastermaterial: Metallic-Roughness, GGX / Smith / Schlick, analytisches
// 3-Punkt-Rig plus IBL (SH9-Irradiance, vorgefilterte Specular-Cubemap, analytische
// BRDF-Approximation), farbtreuer Soft-Clip statt Tonemapping. Ein Shader für alle Materialien.
//
// Texturen pro Material (Group 3): Base Color (sRGB), Normal Map (Tangent Space,
// DirectX- oder OpenGL-Konvention), Mask R = Roughness, G = Metallic, B = AO.
// Anzeige-Modi (camera.modes): x = UV-Checker mit eigener Farbe pro Material-ID,
// y = Normal Map Shade (neutrales Material, nur die Normalen zählen).
//
// Group 0: Kamera + SSAO-Bild · Group 1: Parameter aller Draw-Calls · Group 2: Beleuchtung ·
// Group 3: Material.

struct Camera {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x = Drehung von Licht-Rig und Umgebung um Y in Radiant,
    // y = Checker-Kacheln je UV-Einheit
    light: vec4<f32>,
    // x = UV-Checker, y = Normal Map Shade, z = Schatten, w = SSAO
    modes: vec4<u32>,
};

struct MeshParams {
    tint: vec4<f32>,
    // x: Bit 0 = selektiert, Bit 1 = gehovert · y: Material-ID · z: Mesh-ID + 1
    flags: vec4<u32>,
};

struct Lighting {
    // Irradiance-SH, bereits mit den Cosinus-Lobe-Faktoren multipliziert.
    sh: array<vec4<f32>, 9>,
    // x = Anzahl Cubemap-Mips, y = Exposure
    params: vec4<f32>,
    // Weißabgleich und Intensität der Umgebung pro Kanal
    env_scale: vec4<f32>,
    // Welt → Clip des Key Lights für die Shadow Map
    shadow_view_proj: mat4x4<f32>,
    // x = Weltgröße eines Shadow-Map-Texels, y = Kantenlänge der Shadow Map
    shadow_params: vec4<f32>,
};

struct Material {
    // Bit 0 Base Color · 1 Normal Map · 2 Mask · 3 Normal DirectX · 4 Normal zweikanalig
    flags: vec4<u32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
// Bildschirmgroßes Zwischenergebnis: geblurrtes SSAO (R, 1 = frei). Liegt in der
// Kamera-Group, weil wgpu standardmäßig nur vier Bind-Groups erlaubt.
@group(0) @binding(1) var ssao_tex: texture_2d<f32>;
@group(0) @binding(2) var ssao_sampler: sampler;
@group(1) @binding(0) var<storage, read> mesh_params: array<MeshParams>;
@group(2) @binding(0) var<uniform> lighting: Lighting;
@group(2) @binding(1) var env_specular: texture_cube<f32>;
@group(2) @binding(2) var env_sampler: sampler;
@group(2) @binding(3) var shadow_map: texture_depth_2d;
@group(2) @binding(4) var shadow_sampler: sampler_comparison;
@group(3) @binding(0) var<uniform> material: Material;
@group(3) @binding(1) var tex_base: texture_2d<f32>;
@group(3) @binding(2) var tex_normal: texture_2d<f32>;
@group(3) @binding(3) var tex_mask: texture_2d<f32>;
@group(3) @binding(4) var tex_sampler: sampler;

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

const PI: f32 = 3.14159265;

fn rotate_y(v: vec3<f32>, angle: f32) -> vec3<f32> {
    let s = sin(angle);
    let c = cos(angle);
    return vec3<f32>(c * v.x + s * v.z, v.y, -s * v.x + c * v.z);
}

// --- BRDF -----------------------------------------------------------------------

fn d_ggx(n_dot_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

// Höhenkorrelierter Smith-Term, bereits durch 4·NdotL·NdotV geteilt.
fn v_smith_ggx(n_dot_v: f32, n_dot_l: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    return 0.5 / max(gv + gl, 1e-5);
}

fn f_schlick(f0: vec3<f32>, v_dot_h: f32) -> vec3<f32> {
    let f = pow(1.0 - v_dot_h, 5.0);
    return f0 + (vec3<f32>(1.0) - f0) * f;
}

// Analytische Näherung des vorintegrierten BRDF-Terms (Karis), ersetzt die LUT:
// x = Skalierung von F0, y = Bias. Die Summe x + y ist die gerichtete Albedo eines
// perfekten Reflektors (F0 = 1) — also der Anteil der Energie, den Single-Scattering-
// GGX überhaupt zurückwirft.
fn env_brdf_approx(roughness: f32, n_dot_v: f32) -> vec2<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    return vec2<f32>(-1.04, 1.04) * a004 + r.zw;
}

// Multiscatter-Kompensation (Filament / Fdez-Agüera): Single-Scattering-GGX verliert
// bei hoher Roughness bis zur Hälfte der Energie, raue Metalle werden zu dunkel.
// Die verlorene Energie wird proportional zu F0 zurückgegeben; Blender (Multiscatter
// GGX) und Substance verhalten sich so.
fn energy_compensation(f0: vec3<f32>, dfg: vec2<f32>) -> vec3<f32> {
    let ess = max(dfg.x + dfg.y, 1e-3);
    return vec3<f32>(1.0) + f0 * (1.0 / ess - 1.0);
}

fn sh_irradiance(n: vec3<f32>) -> vec3<f32> {
    var e = lighting.sh[0].rgb * 0.282095;
    e += lighting.sh[1].rgb * (0.488603 * n.y);
    e += lighting.sh[2].rgb * (0.488603 * n.z);
    e += lighting.sh[3].rgb * (0.488603 * n.x);
    e += lighting.sh[4].rgb * (1.092548 * n.x * n.y);
    e += lighting.sh[5].rgb * (1.092548 * n.y * n.z);
    e += lighting.sh[6].rgb * (0.315392 * (3.0 * n.z * n.z - 1.0));
    e += lighting.sh[7].rgb * (1.092548 * n.x * n.z);
    e += lighting.sh[8].rgb * (0.546274 * (n.x * n.x - n.y * n.y));
    return max(e, vec3<f32>(0.0));
}

// Kein Tonemapping unterhalb von Weiß: Eine Fläche, die mit Irradiance/π = 1 beleuchtet
// wird, gibt ihre Textur exakt wieder. Jede Kurve mit Schwarzpunkt oder Toe (ACES,
// PBR Neutral) zerdrückt den dunkelsten Kanal gesättigter Texturen und verfärbt sie —
// gemessen an sRGB (200,100,50): R/B im Render 8–11 statt 4. Oberhalb von Weiß wird
// farbtreu skaliert (Soft-Clip auf dem hellsten Kanal), damit Highlights nicht
// kanalweise abreißen.
fn tonemap_soft_clip(color: vec3<f32>) -> vec3<f32> {
    let knee = 0.9;
    let peak = max(color.r, max(color.g, color.b));
    if peak <= knee {
        return max(color, vec3<f32>(0.0));
    }
    // Reinhard auf dem Überschuss über dem Knie, asymptotisch gegen 1.
    let excess = peak - knee;
    let range = 1.0 - knee;
    let new_peak = knee + range * excess / (excess + range);
    return max(color, vec3<f32>(0.0)) * (new_peak / peak);
}

// --- Anzeige-Modi -----------------------------------------------------------------

// Analytisch gefiltertes Schachbrett (nach Iñigo Quílez): kein Aliasing beim Zoomen,
// keine Textur nötig. Liefert 0..1 als Anteil der hellen Felder im Pixel.
fn checkers_filtered(p: vec2<f32>, ddx: vec2<f32>, ddy: vec2<f32>) -> f32 {
    let w = max(abs(ddx), abs(ddy)) + 0.001;
    let i = 2.0 * (abs(fract((p - 0.5 * w) * 0.5) - 0.5) - abs(fract((p + 0.5 * w) * 0.5) - 0.5)) / w;
    return 0.5 - 0.5 * i.x * i.y;
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> vec3<f32> {
    let k = vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0);
    let p = abs(fract(vec3<f32>(h) + k) * 6.0 - vec3<f32>(3.0));
    return v * mix(vec3<f32>(1.0), clamp(p - vec3<f32>(1.0), vec3<f32>(0.0), vec3<f32>(1.0)), s);
}

// Deutlich unterscheidbare Farbe pro Material-ID (goldener Schnitt auf dem Farbkreis).
fn material_color(material_id: u32) -> vec3<f32> {
    let hue = fract(f32(material_id) * 0.61803398875 + 0.1);
    return hsv_to_rgb(hue, 0.6, 0.95);
}

struct Light {
    dir: vec3<f32>,
    color: vec3<f32>,
};

// Sichtbarkeit des Key Lights aus der Shadow Map, 0 = Schatten, 1 = frei.
// Normal-Offset gegen Shadow Acne (skaliert mit der Texelgröße und dem Winkel zum
// Licht), dazu 5×5-PCF mit Hardware-Vergleich für weiche Kanten. Außerhalb der Map
// gilt: beleuchtet.
fn shadow_visibility(world_pos: vec3<f32>, n: vec3<f32>, l: vec3<f32>) -> f32 {
    if camera.modes.z == 0u {
        return 1.0;
    }
    let n_dot_l = clamp(dot(n, l), 0.0, 1.0);
    let texel_world = lighting.shadow_params.x;
    let offset = n * texel_world * (1.0 + 2.0 * (1.0 - n_dot_l));
    let clip = lighting.shadow_view_proj * vec4<f32>(world_pos + offset, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z >= 1.0 {
        return 1.0;
    }
    let texel = 1.0 / lighting.shadow_params.y;
    var sum = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let o = vec2<f32>(f32(x), f32(y)) * texel;
            sum += textureSampleCompareLevel(shadow_map, shadow_sampler, uv + o, ndc.z);
        }
    }
    return sum / 25.0;
}

fn shade_direct(
    light: Light,
    n: vec3<f32>,
    v: vec3<f32>,
    n_dot_v: f32,
    diffuse_color: vec3<f32>,
    f0: vec3<f32>,
    alpha: f32,
    compensation: vec3<f32>,
) -> vec3<f32> {
    let l = light.dir;
    let n_dot_l = dot(n, l);
    if n_dot_l <= 0.0 {
        return vec3<f32>(0.0);
    }
    let h = normalize(l + v);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);

    let f = f_schlick(f0, v_dot_h);
    let specular = d_ggx(n_dot_h, alpha) * v_smith_ggx(n_dot_v, n_dot_l, alpha) * f * compensation;
    let diffuse = (vec3<f32>(1.0) - f) * diffuse_color / PI;
    return (diffuse + specular) * light.color * n_dot_l;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let params = mesh_params[in.draw];
    let geometric_n = normalize(in.normal);
    let v = normalize(camera.eye.xyz - in.world_pos);
    let yaw = camera.light.x;

    let has_base = (material.flags.x & 1u) != 0u;
    let has_normal = (material.flags.x & 2u) != 0u;
    let has_mask = (material.flags.x & 4u) != 0u;
    let normal_directx = (material.flags.x & 8u) != 0u;
    let normal_two_channel = (material.flags.x & 16u) != 0u;

    // Texturen immer abtasten (leere Slots halten 1×1-Standardwerte), damit alle
    // Ableitungen in uniformem Kontrollfluss entstehen.
    let base_sample = textureSample(tex_base, tex_sampler, in.uv);
    let normal_sample = textureSample(tex_normal, tex_sampler, in.uv).xyz;
    let mask_sample = textureSample(tex_mask, tex_sampler, in.uv).rgb;
    let checker_p = in.uv * camera.light.y;
    let checker_ddx = dpdx(checker_p);
    let checker_ddy = dpdy(checker_p);

    // Normal Map im Tangent Space auf die Geometrie-Normale legen.
    var n = geometric_n;
    if has_normal {
        var t = normal_sample * 2.0 - 1.0;
        if normal_two_channel {
            // BC5 speichert nur X und Y.
            t.z = sqrt(max(1.0 - t.x * t.x - t.y * t.y, 0.0));
        }
        // In unserer Konvention (UV-Ursprung oben links, Bitangente = dP/dv aus
        // MikkTSpace) zeigt +Grün einer DirectX-Map bereits entlang der Bitangente.
        // OpenGL-Maps (Grün nach oben) müssen deshalb gespiegelt werden — empirisch
        // am Substance-Painter-Output des Nutzers verifiziert.
        if !normal_directx {
            t.y = -t.y;
        }
        let tangent = normalize(in.tangent.xyz - geometric_n * dot(geometric_n, in.tangent.xyz));
        let bitangent = cross(geometric_n, tangent) * in.tangent.w;
        n = normalize(tangent * t.x + bitangent * t.y + geometric_n * t.z);
    }
    let n_dot_v = max(dot(n, v), 1e-4);

    // Material: Texturen oder das neutrale Prüfmaterial.
    var albedo = vec3<f32>(0.18) * params.tint.rgb;
    var roughness = 0.45;
    var metallic = 0.0;
    var ao = 1.0;
    if has_base {
        albedo = base_sample.rgb * params.tint.rgb;
    }
    if has_mask {
        roughness = clamp(mask_sample.r, 0.03, 1.0);
        metallic = mask_sample.g;
        ao = mask_sample.b;
    }

    if camera.modes.x != 0u {
        // UV-Checker in der Materialfarbe (Kacheln je UV-Einheit einstellbar): Stretching
        // und Texel-Dichte werden sichtbar, die Beleuchtung bleibt, damit die Form lesbar
        // ist. Hervorgehobene Meshes bekommen ein eigenes Muster — Highlight-Farbe gegen
        // Weiß statt dunkel gegen hell —, das mit keiner Materialfarbe zu verwechseln ist.
        let c = checkers_filtered(checker_p, checker_ddx, checker_ddy);
        let base = material_color(params.flags.y);
        albedo = mix(base * 0.22, base, c);
        if (params.flags.x & 1u) != 0u {
            albedo = mix(vec3<f32>(1.0, 0.42, 0.05), vec3<f32>(1.0), c);
        } else if (params.flags.x & 2u) != 0u {
            albedo = mix(vec3<f32>(0.1, 0.5, 1.0), vec3<f32>(1.0), c);
        }
        roughness = 0.6;
        metallic = 0.0;
        ao = 1.0;
    }
    if camera.modes.y != 0u {
        // Normal Map Shade: neutrales Grau ohne Metall und AO — die Normalen zählen.
        // Roughness bleibt aus der Mask, wenn eine da ist; sonst matt, damit die
        // Umgebung nicht als Glanz stört.
        albedo = vec3<f32>(0.18);
        if !has_mask {
            roughness = 0.7;
        }
        metallic = 0.0;
        ao = 1.0;
    }

    // Im Checker-Modus trägt das Muster selbst die Hervorhebung (siehe oben); die
    // Tönung darüber würde die weißen Felder wieder einfärben.
    let selected = (params.flags.x & 1u) != 0u && camera.modes.x == 0u;
    let hovered = (params.flags.x & 2u) != 0u && camera.modes.x == 0u;
    if selected {
        albedo = mix(albedo, vec3<f32>(1.0, 0.55, 0.15), 0.4);
    } else if hovered {
        albedo = mix(albedo, vec3<f32>(0.4, 0.75, 1.0), 0.25);
    }

    let alpha = max(roughness * roughness, 1e-3);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let diffuse_color = albedo * (1.0 - metallic);

    // Studio-Rig: Key vorne-oben-links, Fill rechts und flacher, Rim von hinten.
    // Neutralweiße Lichter: Farbe kommt ausschließlich aus den Texturen.
    let key = Light(rotate_y(normalize(vec3<f32>(-0.6, 0.8, 0.7)), yaw), vec3<f32>(1.0) * 1.1);
    let fill = Light(rotate_y(normalize(vec3<f32>(0.8, 0.3, 0.4)), yaw), vec3<f32>(1.0) * 0.3);
    let rim = Light(rotate_y(normalize(vec3<f32>(0.2, 0.4, -0.9)), yaw), vec3<f32>(1.0) * 0.5);

    let dfg = env_brdf_approx(roughness, n_dot_v);
    let compensation = energy_compensation(f0, dfg);

    let key_visibility = shadow_visibility(in.world_pos, geometric_n, key.dir);
    var color = key_visibility
        * shade_direct(key, n, v, n_dot_v, diffuse_color, f0, alpha, compensation);
    color += shade_direct(fill, n, v, n_dot_v, diffuse_color, f0, alpha, compensation);
    color += shade_direct(rim, n, v, n_dot_v, diffuse_color, f0, alpha, compensation);

    // Umgebung dreht mit dem Rig: Abfragerichtungen gegenläufig rotieren.
    let env_n = rotate_y(n, -yaw);
    let r = reflect(-v, n);
    let env_r = rotate_y(r, -yaw);
    let mip = roughness * (lighting.params.x - 1.0);
    let prefiltered = textureSampleLevel(env_specular, env_sampler, env_r, mip).rgb;
    let diffuse_ibl = sh_irradiance(env_n) / PI * diffuse_color;
    let specular_ibl = prefiltered * (f0 * dfg.x + dfg.y) * compensation;
    // AO dämpft die Umgebung, nicht die direkten Lichter. SSAO ebenso — liegt in
    // Bildschirmauflösung vor, der PBR-Pass läuft mit MSAA, daher über die Pixelmitte.
    let ssao_uv = in.clip.xy / vec2<f32>(textureDimensions(ssao_tex));
    let ssao_sample = textureSampleLevel(ssao_tex, ssao_sampler, ssao_uv, 0.0).r;
    let ssao = select(1.0, ssao_sample, camera.modes.w != 0u);
    color += (diffuse_ibl + specular_ibl) * lighting.env_scale.rgb * ao * ssao;

    let mapped = tonemap_soft_clip(color * lighting.params.y);
    // Das Target ist sRGB, die Hardware übernimmt die Kodierung.
    return vec4<f32>(mapped, 1.0);
}
