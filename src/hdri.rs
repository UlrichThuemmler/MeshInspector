//! HDRI-Dateien für die Umgebungsbeleuchtung: Ordner `hdri` finden und
//! lesen, Dateien laden und auf Pipeline-Größe bringen, Thumbnails rechnen.
//!
//! Alles hier ist blockierend (Datei-I/O, Decode) und läuft nur in Hintergrund-Threads:
//! Scan und Thumbnails auf Klick (`ui::hdri_picker`), das Laden im IBL-Worker
//! (`render::environment`). Im Startpfad ruft niemand etwas davon auf — außer der
//! IBL-Worker, wenn ein HDRI eingestellt ist, und der hat seinen eigenen Thread.

use std::path::{Component, Path, PathBuf};

use glam::Vec3;

use crate::i18n::tr;
use crate::render::ibl::Environment;

/// Name des Unterordners neben der Exe.
pub const DIR_NAME: &str = "hdri";
/// Unterstützte Endungen, klein geschrieben.
pub const EXTENSIONS: [&str; 2] = ["hdr", "exr"];

/// Breite, auf die jede Umgebung vor der Vorberechnung heruntergerechnet wird. Die
/// Specular-Cubemap hat 256² je Seite, die SH brauchen noch weniger; mehr Pixel kosten
/// nur Zeit (ein 4k-HDRI hätte das Sechzehnfache).
pub const TARGET_WIDTH: usize = 1024;
/// Größer wird gar nicht erst dekodiert: 16k × 8k als RGB32F wären 1,5 GB.
const MAX_DIMENSION: u32 = 16384;
const MAX_FILE_BYTES: u64 = 1 << 30;

/// Größe der Thumbnails in Pixeln (2:1 wie die Equirect).
pub const THUMB_WIDTH: usize = 160;
pub const THUMB_HEIGHT: usize = 80;

#[cfg(has_hdri)]
const STUDIO_HDRI: &[u8] = include_bytes!("../assets/studio.hdr");

/// Eine Datei im HDRI-Ordner.
#[derive(Clone, Debug, PartialEq)]
pub struct HdriFile {
    /// Dateiname inklusive Endung — so steht er auch in `settings.ini`.
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// Sucht `hdri` neben `start` und von dort aufwärts, wie `plugin::manifest::find_plugins_dir`:
/// So findet auch `target\release\meshinspector.exe` den Ordner im Projekt.
pub fn find_dir(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join(DIR_NAME))
        .find(|candidate| candidate.is_dir())
}

/// Der HDRI-Ordner zur laufenden Exe, falls es einen gibt.
pub fn dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    find_dir(exe.parent()?)
}

pub fn is_hdri_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Alle `.hdr`/`.exr` im Ordner, ohne Unterordner, nach Namen sortiert (ohne
/// Groß-/Kleinschreibung). Ein unlesbarer Ordner ergibt eine leere Liste.
pub fn scan_dir(dir: &Path) -> Vec<HdriFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<HdriFile> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let meta = entry.metadata().ok()?;
            if !meta.is_file() || !is_hdri_path(&path) {
                return None;
            }
            Some(HdriFile {
                name: path.file_name()?.to_string_lossy().into_owned(),
                path,
                bytes: meta.len(),
            })
        })
        .collect();
    files.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    files
}

/// Pfad eines HDRI aus seinem Namen (`settings.ini`, `--hdri=`). Nur ein schlichter
/// Dateiname ist erlaubt — `..\..\irgendwas.hdr` landet nicht außerhalb des Ordners.
pub fn resolve(dir: Option<&Path>, name: &str) -> Result<PathBuf, String> {
    let plain = {
        let mut components = Path::new(name).components();
        matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        )
    };
    if !plain {
        return Err(tr().hdri_not_plain_name.to_owned());
    }
    let Some(dir) = dir else {
        return Err(tr().hdri_dir_missing.to_owned());
    };
    let path = dir.join(name);
    if !path.is_file() {
        return Err(tr().hdri_missing_in_dir.to_owned());
    }
    Ok(path)
}

/// Das eingebettete Studio-HDRI bzw. ohne `has_hdri` die prozedurale Umgebung.
pub fn builtin() -> Environment {
    #[cfg(has_hdri)]
    {
        match decode(STUDIO_HDRI, "hdr") {
            Ok(env) => return env,
            Err(e) => {
                log::error!("Eingebettetes HDRI unlesbar ({e}), nutze prozedurale Umgebung")
            }
        }
    }
    Environment::procedural_studio()
}

/// Datei laden und auf Pipeline-Größe bringen. Blockierend.
pub fn load(path: &Path) -> Result<Environment, String> {
    let bytes = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if bytes > MAX_FILE_BYTES {
        return Err(tr().hdri_too_large(&format!("{} MB", bytes >> 20)));
    }
    let mapped = crate::scene::import::map_file(path).map_err(|e| e.to_string())?;
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    Ok(decode(&mapped, &extension)?.fit_width(TARGET_WIDTH))
}

/// Dekodiert `.hdr` oder `.exr` aus dem Speicher. Die Größe wird vor dem Decode
/// geprüft, damit eine riesige oder defekte Kopfzeile keinen Speicher-Abbruch auslöst.
fn decode(bytes: &[u8], extension: &str) -> Result<Environment, String> {
    use image::ImageDecoder;

    fn into_environment(decoder: impl ImageDecoder) -> Result<Environment, String> {
        let (width, height) = decoder.dimensions();
        if width == 0 || height == 0 {
            return Err(tr().image_empty.to_owned());
        }
        if width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(tr().hdri_too_large(&format!("{width} × {height}")));
        }
        let image = image::DynamicImage::from_decoder(decoder)
            .map_err(|e| e.to_string())?
            .into_rgb32f();
        let pixels = image
            .pixels()
            // Negative Werte und NaN (kommen in EXR vor) würden SH und Mittelwert
            // verderben; Unendlich wird auf den größten endlichen Wert gekappt.
            .map(|p| Vec3::new(p[0], p[1], p[2]))
            .map(|c| {
                let fix = |v: f32| {
                    if v.is_nan() {
                        0.0
                    } else {
                        v.clamp(0.0, f32::MAX)
                    }
                };
                Vec3::new(fix(c.x), fix(c.y), fix(c.z))
            })
            .collect();
        Ok(Environment {
            width: width as usize,
            height: height as usize,
            pixels,
        })
    }

    let cursor = std::io::Cursor::new(bytes);
    match extension {
        "hdr" => into_environment(
            image::codecs::hdr::HdrDecoder::new(cursor).map_err(|e| e.to_string())?,
        ),
        "exr" => into_environment(
            image::codecs::openexr::OpenExrDecoder::new(cursor).map_err(|e| e.to_string())?,
        ),
        other => Err(tr().hdri_unsupported_type(other)),
    }
}

/// Mittlere Luminanz, mit dem Raumwinkel der Equirect-Zeilen gewichtet — dieselbe
/// Größe, die der Renderer über den SH-Grundterm normiert.
pub fn mean_luminance(env: &Environment) -> f32 {
    let mut sum = 0.0f64;
    let mut weight = 0.0f64;
    for y in 0..env.height {
        let theta = (y as f64 + 0.5) / env.height as f64 * std::f64::consts::PI;
        let w = theta.sin();
        let row = &env.pixels[y * env.width..(y + 1) * env.width];
        let row_sum: f64 = row.iter().map(|p| luminance(*p) as f64).sum();
        sum += row_sum * w;
        weight += w * env.width as f64;
    }
    if weight > 0.0 {
        (sum / weight) as f32
    } else {
        0.0
    }
}

fn luminance(c: Vec3) -> f32 {
    0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z
}

/// Thumbnail als sRGB-RGBA, `THUMB_WIDTH` × `THUMB_HEIGHT`. Flächenmittel statt
/// Punktabtastung (sonst flimmert eine 4k-Sonne als einzelnes Pixel oder fehlt ganz).
/// Die Belichtung ist auf `target_mean` normiert wie die Umgebung im Renderer, aber
/// über die Luminanz statt pro Kanal: Das Thumbnail soll die Stimmung des HDRI zeigen
/// (Sonnenuntergang bleibt orange), der Weißabgleich ist Sache der Beleuchtung.
pub fn thumbnail(env: &Environment, target_mean: f32) -> Vec<u8> {
    let (w, h) = (THUMB_WIDTH, THUMB_HEIGHT);
    let mut sums = vec![Vec3::ZERO; w * h];
    let mut counts = vec![0u32; w * h];
    for y in 0..env.height {
        let ty = (y * h / env.height).min(h - 1);
        for x in 0..env.width {
            let tx = (x * w / env.width).min(w - 1);
            sums[ty * w + tx] += env.pixels[y * env.width + x];
            counts[ty * w + tx] += 1;
        }
    }
    let mean = mean_luminance(env);
    let exposure = if mean > 1e-6 { target_mean / mean } else { 0.0 };

    let mut rgba = Vec::with_capacity(w * h * 4);
    for (i, sum) in sums.iter().enumerate() {
        // Kleiner als das Thumbnail: Lücken mit dem nächsten Quellpixel füllen.
        let color = if counts[i] > 0 {
            *sum / counts[i] as f32
        } else {
            let (tx, ty) = (i % w, i / w);
            let sx = (tx * env.width / w).min(env.width - 1);
            let sy = (ty * env.height / h).min(env.height - 1);
            env.pixels[sy * env.width + sx]
        };
        let mapped = soft_clip(color * exposure);
        for c in [mapped.x, mapped.y, mapped.z] {
            rgba.push((linear_to_srgb(c) * 255.0 + 0.5) as u8);
        }
        rgba.push(255);
    }
    rgba
}

/// Derselbe farbtreue Soft-Clip wie `tonemap_soft_clip` in `pbr.wgsl`.
fn soft_clip(color: Vec3) -> Vec3 {
    const KNEE: f32 = 0.9;
    let color = color.max(Vec3::ZERO);
    let peak = color.max_element();
    if peak <= KNEE {
        return color;
    }
    let excess = peak - KNEE;
    let range = 1.0 - KNEE;
    let new_peak = KNEE + range * excess / (excess + range);
    color * (new_peak / peak)
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("meshinspector-hdri-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("Temp-Ordner");
        dir
    }

    #[test]
    fn scan_filters_and_sorts_case_insensitively() {
        let dir = temp_dir("scan");
        for name in ["b.EXR", "a.hdr", "C.hdr", "notes.txt", "d.png", "e.exr.bak"] {
            std::fs::write(dir.join(name), b"x").expect("schreiben");
        }
        std::fs::create_dir_all(dir.join("sub.hdr")).expect("Unterordner");
        let names: Vec<String> = scan_dir(&dir).into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["a.hdr", "b.EXR", "C.hdr"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_dir_scans_empty() {
        assert!(scan_dir(Path::new("Z:/gibt/es/nicht")).is_empty());
    }

    #[test]
    fn find_dir_searches_upwards() {
        let root = temp_dir("find");
        let nested = root.join("target").join("release");
        std::fs::create_dir_all(&nested).expect("Unterordner");
        std::fs::create_dir_all(root.join(DIR_NAME)).expect("hdri");
        assert_eq!(find_dir(&nested), Some(root.join(DIR_NAME)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_accepts_only_plain_names() {
        let dir = temp_dir("resolve");
        std::fs::write(dir.join("sky.hdr"), b"x").expect("schreiben");
        assert_eq!(resolve(Some(&dir), "sky.hdr"), Ok(dir.join("sky.hdr")));
        assert!(resolve(Some(&dir), "missing.hdr").is_err());
        assert!(resolve(Some(&dir), "../sky.hdr").is_err());
        assert!(resolve(Some(&dir), "sub/sky.hdr").is_err());
        assert!(resolve(None, "sky.hdr").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defect_file_is_an_error_not_a_panic() {
        let dir = temp_dir("defect");
        for name in ["broken.hdr", "broken.exr", "empty.exr"] {
            let content: &[u8] = if name.starts_with("empty") {
                b""
            } else {
                b"#?RADIANCE\nkaputt"
            };
            std::fs::write(dir.join(name), content).expect("schreiben");
            assert!(load(&dir.join(name)).is_err(), "{name}");
        }
        assert!(load(&dir.join("fehlt.hdr")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hdr_roundtrip_and_fit_to_target_width() {
        // 2048×1024 → eine Halbierung auf 1024×512; Mittelwert bleibt.
        let (w, h) = (2048u32, 1024u32);
        let pixels: Vec<image::Rgb<f32>> = (0..w * h)
            .map(|i| image::Rgb([((i % 7) as f32) * 0.5, 1.0, 2.0]))
            .collect();
        let mut encoded = Vec::new();
        image::codecs::hdr::HdrEncoder::new(&mut encoded)
            .encode(&pixels, w as usize, h as usize)
            .expect("HDR kodieren");
        let dir = temp_dir("fit");
        let path = dir.join("big.hdr");
        std::fs::write(&path, &encoded).expect("schreiben");
        let env = load(&path).expect("laden");
        assert_eq!((env.width, env.height), (1024, 512));
        let mean_g = env.pixels.iter().map(|p| p.y).sum::<f32>() / env.pixels.len() as f32;
        assert!((mean_g - 1.0).abs() < 0.02, "{mean_g}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exr_decodes() {
        let (w, h) = (64u32, 32u32);
        let image = image::Rgb32FImage::from_pixel(w, h, image::Rgb([0.25, 0.5, 4.0]));
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb32F(image)
            .write_to(&mut encoded, image::ImageFormat::OpenExr)
            .expect("EXR kodieren");
        let env = decode(encoded.get_ref(), "exr").expect("EXR lesen");
        assert_eq!((env.width, env.height), (64, 32));
        assert!((env.pixels[0] - Vec3::new(0.25, 0.5, 4.0)).length() < 1e-3);
    }

    #[test]
    fn thumbnail_normalizes_exposure() {
        // Zwei gleichförmige Umgebungen, die sich nur in der Helligkeit unterscheiden,
        // ergeben dasselbe Thumbnail; der Mittelwert landet auf `target_mean`.
        let make = |v: f32| Environment {
            width: 320,
            height: 160,
            pixels: vec![Vec3::splat(v); 320 * 160],
        };
        let dark = thumbnail(&make(0.01), 0.5);
        let bright = thumbnail(&make(80.0), 0.5);
        assert_eq!(dark.len(), THUMB_WIDTH * THUMB_HEIGHT * 4);
        assert_eq!(dark, bright);
        let expected = (linear_to_srgb(0.5) * 255.0 + 0.5) as u8;
        assert!(dark[0].abs_diff(expected) <= 1, "{} vs {expected}", dark[0]);
        assert_eq!(dark[3], 255);
    }

    #[test]
    fn thumbnail_keeps_hue_and_handles_small_sources() {
        // Warme Umgebung bleibt warm (kein Weißabgleich im Thumbnail), und eine Quelle
        // kleiner als das Thumbnail füllt jedes Pixel.
        let env = Environment {
            width: 16,
            height: 8,
            pixels: vec![Vec3::new(1.0, 0.5, 0.25); 16 * 8],
        };
        let rgba = thumbnail(&env, 0.4);
        assert!(rgba
            .chunks(4)
            .all(|p| p[0] > p[1] && p[1] > p[2] && p[2] > 0));
    }

    #[test]
    fn builtin_studio_is_not_damped() {
        // `ENV_PEAK_IRRADIANCE` ist auf das eingebettete Studio gemessen: Es darf nicht
        // gedämpft werden, sonst verschiebt sich die Farbtreue-Kalibrierung.
        #[cfg(has_hdri)]
        {
            use crate::render::ibl;
            let env = builtin();
            let sh = ibl::irradiance_sh9(&env);
            let mut scale = [0.0; 3];
            for (c, s) in scale.iter_mut().enumerate() {
                let mean =
                    sh[0][c] / std::f32::consts::PI / (0.282_095 * 4.0 * std::f32::consts::PI);
                *s = crate::render::ENV_TARGET_MEAN / mean;
            }
            let peak = ibl::peak_irradiance(&sh, scale);
            assert!(peak <= crate::render::ENV_PEAK_IRRADIANCE, "{peak}");
            assert!(peak > crate::render::ENV_PEAK_IRRADIANCE - 0.01, "{peak}");
        }
    }

    #[test]
    fn mean_luminance_weights_by_solid_angle() {
        // Hell nur in der obersten und untersten Zeile (Pole, kleiner Raumwinkel):
        // Der gewichtete Mittelwert liegt deutlich unter dem Zeilenmittel 1/4.
        let (w, h) = (8, 4);
        let mut pixels = vec![Vec3::ZERO; w * h];
        for x in 0..w {
            pixels[x] = Vec3::ONE;
        }
        let env = Environment {
            width: w,
            height: h,
            pixels,
        };
        let mean = mean_luminance(&env);
        assert!(mean > 0.0 && mean < 0.2, "{mean}");
    }
}
