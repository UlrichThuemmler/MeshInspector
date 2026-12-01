//! Image-Based Lighting aus einer Equirect-Umgebung.
//!
//! Alles läuft auf der CPU in einem Worker-Thread, parallel über rayon:
//! - **SH9-Irradiance** für den diffusen Anteil — neun Koeffizienten, zur Laufzeit
//!   keine Textur.
//! - **GGX-vorgefilterte Specular-Cubemap** mit einer Mip-Stufe pro Roughness-Bereich.
//!
//! Der BRDF-Term wird im Shader analytisch approximiert, deshalb gibt es keine LUT.
//! Laden und Dekodieren der Dateien steht in `hdri.rs`, der Worker in `environment.rs`.
//! Ohne eingebettetes HDRI liefert `Environment::procedural_studio` eine neutrale
//! Studio-Umgebung, deren Softboxen an den Positionen des analytischen Rigs liegen.

use glam::{Vec2, Vec3};
use half::f16;
use rayon::prelude::*;

/// Basisauflösung der Specular-Cubemap (Kantenlänge einer Seite).
pub const CUBE_SIZE: u32 = 256;
/// Anzahl Mip-Stufen der Cubemap; Roughness 0..1 wird auf 0..MIPS-1 abgebildet.
pub const CUBE_MIPS: u32 = 7;
const PREFILTER_SAMPLES: u32 = 64;
/// LOD-Bias der gefilterten Importance-Samples: etwas weicher als der Raumwinkel
/// verlangt, unterdrückt das letzte Restrauschen kleiner, sehr heller Lichtquellen.
const PREFILTER_LOD_BIAS: f32 = 1.0;

/// Lineare RGB-Radiance, Equirect-Projektion, Zeile 0 = Zenit, +Y ist oben.
pub struct Environment {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Vec3>,
}

impl Environment {
    /// Neutrales Studio: dunkler Boden, heller Himmel, drei Softboxen in den
    /// Richtungen von Key, Fill und Rim des analytischen Rigs.
    pub fn procedural_studio() -> Self {
        const W: usize = 256;
        const H: usize = 128;
        let lights = [
            (Vec3::new(-0.6, 0.8, 0.7).normalize(), 5.0, 0.22),
            (Vec3::new(0.8, 0.3, 0.4).normalize(), 1.6, 0.35),
            (Vec3::new(0.2, 0.4, -0.9).normalize(), 3.0, 0.18),
        ];

        let mut pixels = Vec::with_capacity(W * H);
        for y in 0..H {
            for x in 0..W {
                let dir = uv_to_dir(Vec2::new(
                    (x as f32 + 0.5) / W as f32,
                    (y as f32 + 0.5) / H as f32,
                ));
                // Himmel leicht kühl, Horizont neutral, Boden dunkel.
                let up = dir.y.clamp(-1.0, 1.0);
                let mut color = if up >= 0.0 {
                    Vec3::new(0.16, 0.17, 0.19).lerp(Vec3::new(0.30, 0.33, 0.38), up)
                } else {
                    Vec3::new(0.16, 0.17, 0.19).lerp(Vec3::new(0.05, 0.05, 0.05), -up)
                };
                for (light_dir, intensity, sigma) in lights {
                    let angle = dir.dot(light_dir).clamp(-1.0, 1.0).acos();
                    let falloff = (-(angle * angle) / (2.0 * sigma * sigma)).exp();
                    color += Vec3::new(1.0, 0.98, 0.95) * intensity * falloff;
                }
                pixels.push(color);
            }
        }
        Self {
            width: W,
            height: H,
            pixels,
        }
    }

    /// Bilinear gefiltert, horizontal umlaufend.
    pub fn sample(&self, dir: Vec3) -> Vec3 {
        let uv = dir_to_uv(dir);
        let fx = uv.x * self.width as f32 - 0.5;
        let fy = (uv.y * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let x0 = fx.floor();
        let y0 = fy.floor() as usize;
        let tx = fx - x0;
        let ty = fy - y0 as f32;
        let x0 = x0.rem_euclid(self.width as f32) as usize;
        let x1 = (x0 + 1) % self.width;
        let y1 = (y0 + 1).min(self.height - 1);

        let p = |x: usize, y: usize| self.pixels[y * self.width + x];
        let top = p(x0, y0).lerp(p(x1, y0), tx);
        let bottom = p(x0, y1).lerp(p(x1, y1), tx);
        top.lerp(bottom, ty)
    }

    /// Halbiert so lange, bis die Breite höchstens das Anderthalbfache von `max_width`
    /// beträgt: 4096 → 1024, 2048 → 1024, 1024 bleibt. Box-Filter, der Mittelwert und
    /// damit die Normierung im Renderer bleiben erhalten.
    pub fn fit_width(self, max_width: usize) -> Self {
        let mut env = self;
        while env.width * 2 > max_width * 3 && env.height > 1 {
            env = env.downsample();
        }
        env
    }

    /// Halbe Auflösung, 2×2-Box-Filter (horizontal umlaufend).
    fn downsample(&self) -> Self {
        let width = (self.width / 2).max(1);
        let height = (self.height / 2).max(1);
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            let y0 = (2 * y).min(self.height - 1);
            let y1 = (2 * y + 1).min(self.height - 1);
            for x in 0..width {
                let x0 = (2 * x) % self.width;
                let x1 = (2 * x + 1) % self.width;
                let p = |x: usize, y: usize| self.pixels[y * self.width + x];
                pixels.push((p(x0, y0) + p(x1, y0) + p(x0, y1) + p(x1, y1)) * 0.25);
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }
}

/// Mip-Pyramide der Umgebung für gefiltertes Importance-Sampling: Jedes Sample liest
/// die Stufe, deren Texel-Raumwinkel zu seinem eigenen Raumwinkel passt. So mittelt
/// ein Sample über die ganze Fläche, die es vertritt, statt einen einzelnen Texel zu
/// treffen — kleine, sehr helle Lichter (Sonne, Softbox-Kanten) rauschen sonst als
/// „Sparkles" in die mittleren Roughness-Stufen.
pub struct EnvPyramid {
    levels: Vec<Environment>,
}

impl EnvPyramid {
    pub fn build(base: &Environment) -> Self {
        let mut levels = vec![Environment {
            width: base.width,
            height: base.height,
            pixels: base.pixels.clone(),
        }];
        while levels.last().is_some_and(|l| l.height > 4) {
            let next = levels.last().expect("mindestens eine Stufe").downsample();
            levels.push(next);
        }
        Self { levels }
    }

    /// Raumwinkel eines Texels der Basisstufe (Mittelwert über die Kugel).
    fn base_texel_solid_angle(&self) -> f32 {
        let base = &self.levels[0];
        4.0 * std::f32::consts::PI / (base.width * base.height) as f32
    }

    /// Trilinear: bilinear in zwei Stufen, dazwischen linear.
    pub fn sample_lod(&self, dir: Vec3, lod: f32) -> Vec3 {
        let max_lod = (self.levels.len() - 1) as f32;
        let lod = lod.clamp(0.0, max_lod);
        let lower = lod.floor() as usize;
        let upper = (lower + 1).min(self.levels.len() - 1);
        let t = lod - lower as f32;
        let a = self.levels[lower].sample(dir);
        if t <= 1e-4 || lower == upper {
            return a;
        }
        a.lerp(self.levels[upper].sample(dir), t)
    }
}

fn dir_to_uv(dir: Vec3) -> Vec2 {
    let d = dir.normalize_or_zero();
    let u = d.x.atan2(-d.z) / std::f32::consts::TAU + 0.5;
    let v = d.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
    Vec2::new(u, v)
}

fn uv_to_dir(uv: Vec2) -> Vec3 {
    let phi = (uv.x - 0.5) * std::f32::consts::TAU;
    let theta = uv.y * std::f32::consts::PI;
    let (sin_theta, cos_theta) = theta.sin_cos();
    let (sin_phi, cos_phi) = phi.sin_cos();
    Vec3::new(sin_theta * sin_phi, cos_theta, -sin_theta * cos_phi)
}

/// Eine Mip-Stufe der Cubemap: sechs Seiten hintereinander, RGBA16F.
pub struct CubeMip {
    pub size: u32,
    pub data: Vec<u16>,
}

pub struct IblData {
    /// Irradiance-Koeffizienten, bereits mit den Cosinus-Lobe-Faktoren multipliziert.
    /// Der Shader summiert `sh[i] * Y_i(n)` und erhält direkt E(n).
    pub sh: [[f32; 4]; 9],
    pub mips: Vec<CubeMip>,
}

/// Vorberechnung mit Abbruch: `keep_going` wird zwischen den Stufen gefragt (SH, jede
/// Mip). Ist eine neuere Umgebung angefordert, endet die Arbeit nach höchstens einer
/// Stufe statt nach der ganzen Vorfilterung.
pub fn compute_cancellable(
    env: &Environment,
    keep_going: &(dyn Fn() -> bool + Sync),
) -> Option<IblData> {
    let sh = irradiance_sh9(env);
    let mips = prefilter_specular(env, keep_going)?;
    Some(IblData { sh, mips })
}

/// Hellste diffuse Beleuchtung über alle Normalen: max E(n)/π als Luminanz, aus den
/// SH-Koeffizienten (`sh` wie in `IblData`, Kanäle vorher mit `scale` gewichtet).
/// Abgetastet über eine Fibonacci-Kugel — SH9 ist so glatt, dass 256 Richtungen reichen.
pub fn peak_irradiance(sh: &[[f32; 4]; 9], scale: [f32; 3]) -> f32 {
    const SAMPLES: usize = 256;
    let golden = std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
    (0..SAMPLES)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / SAMPLES as f32;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let phi = golden * i as f32;
            let basis = sh_basis(Vec3::new(r * phi.cos(), y, r * phi.sin()));
            let mut e = [0.0f32; 3];
            for (k, b) in basis.iter().enumerate() {
                for c in 0..3 {
                    e[c] += sh[k][c] * b;
                }
            }
            (0.2126 * e[0] * scale[0] + 0.7152 * e[1] * scale[1] + 0.0722 * e[2] * scale[2])
                / std::f32::consts::PI
        })
        .fold(0.0, f32::max)
}

/// Projektion der Umgebung auf die ersten neun Spherical Harmonics, gefaltet mit
/// dem Cosinus-Lobe (A0 = π, A1 = 2π/3, A2 = π/4).
pub fn irradiance_sh9(env: &Environment) -> [[f32; 4]; 9] {
    let rows: Vec<[Vec3; 9]> = (0..env.height)
        .into_par_iter()
        .map(|y| {
            let mut acc = [Vec3::ZERO; 9];
            let v = (y as f32 + 0.5) / env.height as f32;
            let theta = v * std::f32::consts::PI;
            // Raumwinkel eines Equirect-Pixels: dφ · dθ · sin θ
            let solid_angle = (std::f32::consts::TAU / env.width as f32)
                * (std::f32::consts::PI / env.height as f32)
                * theta.sin();
            for x in 0..env.width {
                let dir = uv_to_dir(Vec2::new((x as f32 + 0.5) / env.width as f32, v));
                let radiance = env.pixels[y * env.width + x] * solid_angle;
                let basis = sh_basis(dir);
                for i in 0..9 {
                    acc[i] += radiance * basis[i];
                }
            }
            acc
        })
        .collect();

    let mut sum = [Vec3::ZERO; 9];
    for row in rows {
        for i in 0..9 {
            sum[i] += row[i];
        }
    }

    let a = [
        std::f32::consts::PI,
        2.0 * std::f32::consts::PI / 3.0,
        2.0 * std::f32::consts::PI / 3.0,
        2.0 * std::f32::consts::PI / 3.0,
        std::f32::consts::PI / 4.0,
        std::f32::consts::PI / 4.0,
        std::f32::consts::PI / 4.0,
        std::f32::consts::PI / 4.0,
        std::f32::consts::PI / 4.0,
    ];
    let mut out = [[0.0; 4]; 9];
    for i in 0..9 {
        let c = sum[i] * a[i];
        out[i] = [c.x, c.y, c.z, 0.0];
    }
    out
}

fn sh_basis(d: Vec3) -> [f32; 9] {
    [
        0.282_095,
        0.488_603 * d.y,
        0.488_603 * d.z,
        0.488_603 * d.x,
        1.092_548 * d.x * d.y,
        1.092_548 * d.y * d.z,
        0.315_392 * (3.0 * d.z * d.z - 1.0),
        1.092_548 * d.x * d.z,
        0.546_274 * (d.x * d.x - d.y * d.y),
    ]
}

/// Richtung eines Cubemap-Texels, Seitenreihenfolge +X −X +Y −Y +Z −Z wie in wgpu.
fn cube_dir(face: u32, u: f32, v: f32) -> Vec3 {
    match face {
        0 => Vec3::new(1.0, -v, -u),
        1 => Vec3::new(-1.0, -v, u),
        2 => Vec3::new(u, 1.0, v),
        3 => Vec3::new(u, -1.0, -v),
        4 => Vec3::new(u, -v, 1.0),
        _ => Vec3::new(-u, -v, -1.0),
    }
    .normalize()
}

fn prefilter_specular(
    env: &Environment,
    keep_going: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<CubeMip>> {
    let pyramid = EnvPyramid::build(env);
    (0..CUBE_MIPS)
        .map(|mip| {
            if !keep_going() {
                return None;
            }
            let size = (CUBE_SIZE >> mip).max(1);
            let roughness = mip as f32 / (CUBE_MIPS - 1) as f32;
            let texels: Vec<[u16; 4]> = (0..6 * size * size)
                .into_par_iter()
                .map(|i| {
                    let face = i / (size * size);
                    let rem = i % (size * size);
                    let x = rem % size;
                    let y = rem / size;
                    let u = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                    let v = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                    let dir = cube_dir(face, u, v);
                    let color = if mip == 0 {
                        env.sample(dir)
                    } else {
                        prefilter_direction(&pyramid, dir, roughness)
                    };
                    [
                        f16::from_f32(color.x).to_bits(),
                        f16::from_f32(color.y).to_bits(),
                        f16::from_f32(color.z).to_bits(),
                        f16::from_f32(1.0).to_bits(),
                    ]
                })
                .collect();
            Some(CubeMip {
                size,
                data: texels.into_iter().flatten().collect(),
            })
        })
        .collect()
}

/// GGX-Importance-Sampling um die Normale (N = V = R, Split-Sum-Näherung) mit
/// gefilterten Samples (Colbert & Křivánek): Die LOD jedes Samples folgt aus dem
/// Verhältnis seines Raumwinkels 1/(N·pdf) zum Raumwinkel eines Quelltexels.
fn prefilter_direction(env: &EnvPyramid, n: Vec3, roughness: f32) -> Vec3 {
    let alpha = (roughness * roughness).max(1e-4);
    let (tangent, bitangent) = orthonormal_basis(n);
    let texel_solid_angle = env.base_texel_solid_angle();
    let mut sum = Vec3::ZERO;
    let mut weight = 0.0;
    for i in 0..PREFILTER_SAMPLES {
        let (xi1, xi2) = hammersley(i, PREFILTER_SAMPLES);
        let phi = std::f32::consts::TAU * xi1;
        let cos_theta = ((1.0 - xi2) / (1.0 + (alpha * alpha - 1.0) * xi2)).sqrt();
        let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
        let h_local = Vec3::new(sin_theta * phi.cos(), sin_theta * phi.sin(), cos_theta);
        let h = tangent * h_local.x + bitangent * h_local.y + n * h_local.z;
        let n_dot_h = cos_theta;
        let l = 2.0 * n_dot_h * h - n;
        let n_dot_l = n.dot(l);
        if n_dot_l > 0.0 {
            // pdf(l) = D(h)·NdotH / (4·VdotH) = D(h) / 4 für N = V.
            let pdf = d_ggx(n_dot_h, alpha) * 0.25;
            let sample_solid_angle = 1.0 / (PREFILTER_SAMPLES as f32 * pdf.max(1e-6));
            let lod = 0.5 * (sample_solid_angle / texel_solid_angle).log2() + PREFILTER_LOD_BIAS;
            sum += env.sample_lod(l, lod) * n_dot_l;
            weight += n_dot_l;
        }
    }
    if weight > 0.0 {
        sum / weight
    } else {
        env.sample_lod(n, 0.0)
    }
}

fn d_ggx(n_dot_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    a2 / (std::f32::consts::PI * d * d)
}

fn orthonormal_basis(n: Vec3) -> (Vec3, Vec3) {
    let helper = if n.y.abs() < 0.999 { Vec3::Y } else { Vec3::X };
    let tangent = helper.cross(n).normalize();
    let bitangent = n.cross(tangent);
    (tangent, bitangent)
}

fn hammersley(i: u32, n: u32) -> (f32, f32) {
    let radical_inverse = (i.reverse_bits() as f32) * 2.328_306_4e-10;
    ((i as f32 + 0.5) / n as f32, radical_inverse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uv_roundtrip() {
        for (u, v) in [(0.1, 0.3), (0.5, 0.5), (0.9, 0.8)] {
            let dir = uv_to_dir(Vec2::new(u, v));
            let back = dir_to_uv(dir);
            assert!((back.x - u).abs() < 1e-4, "u: {u} -> {}", back.x);
            assert!((back.y - v).abs() < 1e-4, "v: {v} -> {}", back.y);
        }
    }

    #[test]
    fn constant_environment_gives_flat_irradiance() {
        let env = Environment {
            width: 64,
            height: 32,
            pixels: vec![Vec3::ONE; 64 * 32],
        };
        let sh = irradiance_sh9(&env);
        // E(n) für eine konstante Umgebung L=1 ist π, unabhängig von n.
        for dir in [
            Vec3::Y,
            Vec3::X,
            Vec3::NEG_Z,
            Vec3::new(0.3, -0.5, 0.8).normalize(),
        ] {
            let basis = sh_basis(dir);
            let e: f32 = (0..9).map(|i| sh[i][0] * basis[i]).sum();
            assert!((e - std::f32::consts::PI).abs() < 0.05, "E = {e}");
        }
    }

    #[test]
    fn prefilter_preserves_constant_environment() {
        let env = Environment {
            width: 64,
            height: 32,
            pixels: vec![Vec3::splat(0.7); 64 * 32],
        };
        let pyramid = EnvPyramid::build(&env);
        for roughness in [0.2, 0.5, 1.0] {
            let c = prefilter_direction(&pyramid, Vec3::new(0.3, 0.5, -0.8).normalize(), roughness);
            assert!((c.x - 0.7).abs() < 1e-3, "roughness {roughness}: {c}");
        }
    }

    #[test]
    fn pyramid_levels_keep_the_mean() {
        let mut pixels = Vec::new();
        for y in 0..32 {
            for x in 0..64 {
                pixels.push(Vec3::splat(((x + y) % 5) as f32));
            }
        }
        let env = Environment {
            width: 64,
            height: 32,
            pixels,
        };
        let mean =
            |e: &Environment| e.pixels.iter().map(|p| p.x).sum::<f32>() / e.pixels.len() as f32;
        let pyramid = EnvPyramid::build(&env);
        assert!(pyramid.levels.len() >= 3);
        for level in &pyramid.levels {
            assert!(
                (mean(level) - mean(&env)).abs() < 0.05,
                "{}x{}",
                level.width,
                level.height
            );
        }
    }

    #[test]
    fn cube_directions_are_unit_and_point_to_their_face() {
        assert!((cube_dir(0, 0.0, 0.0) - Vec3::X).length() < 1e-6);
        assert!((cube_dir(1, 0.0, 0.0) - Vec3::NEG_X).length() < 1e-6);
        assert!((cube_dir(2, 0.0, 0.0) - Vec3::Y).length() < 1e-6);
        assert!((cube_dir(3, 0.0, 0.0) - Vec3::NEG_Y).length() < 1e-6);
        assert!((cube_dir(4, 0.0, 0.0) - Vec3::Z).length() < 1e-6);
        assert!((cube_dir(5, 0.0, 0.0) - Vec3::NEG_Z).length() < 1e-6);
    }
}
