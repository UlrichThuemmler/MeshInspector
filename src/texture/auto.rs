//! Auto-Zuweisung von Texturen nach dieser Namenskonvention:
//!
//! `{Stem}[_Variante]_{C|N|RMA}[_{n} | .{1001+n}]`
//!
//! `Stem` ist der Dateiname des Modells ohne Endung, wahlweise ohne `_LP`/`_HP`.
//! `n` ist der Index der Material-ID (0 = ohne Suffix). Gesucht wird im Ordner des
//! Modells, in `textures/` daneben und in `../textures/`.

use std::path::{Path, PathBuf};

use super::Channel;

pub struct AutoMatch {
    pub material_index: usize,
    pub channel: Channel,
    pub path: PathBuf,
}

const IMAGE_EXTENSIONS: [&str; 5] = ["png", "tga", "jpg", "jpeg", "dds"];

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

pub fn find_textures(model_path: &Path, material_count: usize) -> Vec<AutoMatch> {
    let Some(dir) = model_path.parent() else {
        return Vec::new();
    };
    let Some(file_stem) = model_path.file_stem().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    let stems = stem_candidates(file_stem);
    let search_dirs = [
        dir.to_path_buf(),
        dir.join("textures"),
        dir.join("..").join("textures"),
    ];

    let mut found: Vec<AutoMatch> = Vec::new();
    for search_dir in search_dirs {
        let Ok(entries) = std::fs::read_dir(&search_dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| is_image_path(p))
            .collect();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some((channel, index)) = stems.iter().find_map(|stem| parse_name(name, stem))
            else {
                continue;
            };
            if index >= material_count {
                continue;
            }
            // Erster Treffer pro Slot gewinnt (Varianten wie _Green kommen danach).
            if found
                .iter()
                .any(|m| m.material_index == index && m.channel == channel)
            {
                continue;
            }
            found.push(AutoMatch {
                material_index: index,
                channel,
                path,
            });
        }
    }
    found
}

/// Modellname mit und ohne LOD-Suffix.
fn stem_candidates(file_stem: &str) -> Vec<String> {
    let mut stems = vec![file_stem.to_owned()];
    for suffix in ["_LP", "_HP", "_low", "_high", "_Low", "_High"] {
        if let Some(base) = file_stem.strip_suffix(suffix) {
            stems.push(base.to_owned());
        }
    }
    stems
}

/// Zerlegt `W_Axt_Green_C_2` bzw. `W_Axt_C.1003` in (Kanal, Material-Index).
fn parse_name(texture_stem: &str, model_stem: &str) -> Option<(Channel, usize)> {
    if texture_stem.len() <= model_stem.len()
        || !texture_stem[..model_stem.len()].eq_ignore_ascii_case(model_stem)
    {
        return None;
    }
    let rest = texture_stem[model_stem.len()..].strip_prefix('_')?;
    let parts: Vec<&str> = rest.split('_').collect();

    for (i, part) in parts.iter().enumerate() {
        let (type_token, udim) = match part.split_once('.') {
            Some((t, u)) => (t, Some(u)),
            None => (*part, None),
        };
        let Some(channel) = Channel::from_type_token(type_token) else {
            continue;
        };
        let index = if let Some(udim) = udim {
            udim.parse::<usize>().ok()?.checked_sub(1001)?
        } else if let Some(next) = parts.get(i + 1) {
            if next.chars().all(|c| c.is_ascii_digit()) && !next.is_empty() {
                next.parse::<usize>().ok()?
            } else {
                return None;
            }
        } else {
            0
        };
        return Some((channel, index));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_naming_convention() {
        let p = |name| parse_name(name, "W_Axt");
        assert_eq!(p("W_Axt_C"), Some((Channel::BaseColor, 0)));
        assert_eq!(p("W_Axt_N"), Some((Channel::Normal, 0)));
        assert_eq!(p("W_Axt_RMA"), Some((Channel::Mask, 0)));
        assert_eq!(p("W_Axt_Green_C"), Some((Channel::BaseColor, 0)));
        assert_eq!(p("W_Axt_C_2"), Some((Channel::BaseColor, 2)));
        assert_eq!(p("W_Axt_C.1003"), Some((Channel::BaseColor, 2)));
        assert_eq!(p("w_axt_rma_1"), Some((Channel::Mask, 1)));
        assert_eq!(p("W_Axt"), None);
        assert_eq!(p("W_Axt_Extra"), None);
        assert_eq!(p("W_Axtmann_C"), None);
    }

    #[test]
    fn strips_lod_suffix() {
        assert_eq!(stem_candidates("W_Axt_LP"), vec!["W_Axt_LP", "W_Axt"]);
        assert_eq!(stem_candidates("Rock"), vec!["Rock"]);
    }
}
