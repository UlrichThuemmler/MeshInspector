//! Plugin-Ordner finden und Manifeste lesen. Läuft nur im Scan-Thread, den ein Klick auf
//! das Plugin-Icon startet — nie beim Programmstart. Hier wird keine DLL angefasst.
//!
//! Ein Plugin ist ein Unterordner von `plugins` mit einer `plugin.toml`:
//!
//! ```toml
//! name = "Flip normals"                 # Englisch, zugleich Rückfall
//! name_de = "Normalen umdrehen"          # optional, für die deutsche Oberfläche
//! description = "Flips normals and winding."
//! description_de = "Dreht Normalen und Wicklung."
//! kind = "mesh-script"            # function | mesh-script | tool
//! library = "flip_normals.dll"    # relativ zum Plugin-Ordner
//! abi = 1
//! ```
//!
//! Gelesen wird eine flache TOML-Teilmenge (`key = "text"` oder `key = zahl`, `#` für
//! Kommentare). Dafür ein TOML-Crate einzubinden, stünde in keinem Verhältnis.

use std::path::{Component, Path, PathBuf};

use super::abi::ABI_VERSION;
use crate::i18n::tr;

pub const MANIFEST_FILE: &str = "plugin.toml";

/// Ein Text aus dem Manifest in Englisch (Pflicht, Rückfall) und optional Deutsch.
/// Gewählt wird erst beim Anzeigen, damit eine Sprachumschaltung sofort wirkt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Localized {
    pub en: String,
    pub de: Option<String>,
}

impl Localized {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            en: text.into(),
            de: None,
        }
    }

    /// Der Text in der aktiven Sprache; ohne deutsche Fassung der englische.
    pub fn get(&self) -> &str {
        match (crate::i18n::language(), &self.de) {
            (crate::i18n::Language::De, Some(de)) if !de.is_empty() => de,
            _ => &self.en,
        }
    }
}
pub const PLUGINS_DIR: &str = "plugins";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    Function,
    MeshScript,
    Tool,
}

impl PluginKind {
    /// Bezeichnung in der Plugin-Liste, in der aktiven Sprache.
    pub fn label(self) -> &'static str {
        let t = tr();
        match self {
            PluginKind::Function => t.kind_function,
            PluginKind::MeshScript => t.kind_mesh_script,
            PluginKind::Tool => t.kind_tool,
        }
    }
}

/// Ein Eintrag der Plugin-Liste. Auch defekte Manifeste erscheinen, mit `problem` —
/// ein Ordner, der kommentarlos fehlt, wäre schwerer zu finden als einer mit Hinweis.
#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub dir: PathBuf,
    pub name: Localized,
    pub description: Localized,
    pub kind: PluginKind,
    pub library: PathBuf,
    pub problem: Option<String>,
}

pub struct ScanResult {
    /// Der gefundene Ordner, oder der Ort, an dem er erwartet wird.
    pub dir: PathBuf,
    pub exists: bool,
    pub plugins: Vec<PluginInfo>,
}

/// Sucht `plugins` neben `start` und von dort aufwärts. So findet sowohl die Exe unter
/// `target\release` als auch `cargo run` den Ordner im Projektverzeichnis.
pub fn find_plugins_dir(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join(PLUGINS_DIR))
        .find(|candidate| candidate.is_dir())
}

/// Liest alle Manifeste. Blockierendes I/O — nur aus einem Hintergrund-Thread aufrufen.
pub fn scan() -> ScanResult {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    match find_plugins_dir(&exe_dir) {
        Some(dir) => {
            let plugins = scan_dir(&dir);
            ScanResult {
                dir,
                exists: true,
                plugins,
            }
        }
        None => ScanResult {
            dir: exe_dir.join(PLUGINS_DIR),
            exists: false,
            plugins: Vec::new(),
        },
    }
}

pub fn scan_dir(dir: &Path) -> Vec<PluginInfo> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut plugins: Vec<PluginInfo> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join(MANIFEST_FILE).is_file())
        .map(|path| read_plugin(&path))
        .collect();
    plugins.sort_by_key(|p| p.name.en.to_lowercase());
    plugins
}

fn read_plugin(dir: &Path) -> PluginInfo {
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parsed = std::fs::read_to_string(dir.join(MANIFEST_FILE))
        .map_err(|e| tr().manifest_unreadable(MANIFEST_FILE, &e.to_string()))
        .and_then(|text| parse_manifest(&text));
    match parsed {
        Ok(manifest) => PluginInfo {
            dir: dir.to_path_buf(),
            name: manifest.name,
            description: manifest.description,
            kind: manifest.kind,
            library: dir.join(manifest.library),
            problem: None,
        },
        Err(problem) => PluginInfo {
            dir: dir.to_path_buf(),
            name: Localized::plain(folder),
            description: Localized::default(),
            kind: PluginKind::Function,
            library: PathBuf::new(),
            problem: Some(problem),
        },
    }
}

#[derive(Debug, PartialEq)]
struct Manifest {
    name: Localized,
    description: Localized,
    kind: PluginKind,
    library: PathBuf,
}

fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut name = None;
    let mut description = String::new();
    let mut name_de = None;
    let mut description_de = None;
    let mut kind = PluginKind::Function;
    let mut library = None;
    let mut abi = ABI_VERSION;

    // Ein BOM am Dateianfang (Windows-Editoren) gehört nicht zum ersten Schlüssel.
    for (number, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| tr().manifest_key_value_expected(number + 1))?;
        let value =
            parse_value(value.trim()).ok_or_else(|| tr().manifest_value_unreadable(number + 1))?;
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = value,
            "name_de" => name_de = Some(value),
            "description_de" => description_de = Some(value),
            "library" => library = Some(value),
            "kind" => {
                kind = match value.as_str() {
                    "function" => PluginKind::Function,
                    "mesh-script" => PluginKind::MeshScript,
                    "tool" => PluginKind::Tool,
                    other => return Err(tr().manifest_kind_unknown(other)),
                }
            }
            "abi" => {
                abi = value
                    .parse()
                    .map_err(|_| tr().manifest_abi_not_a_number(&value))?
            }
            // Unbekannte Schlüssel überlesen: neuere Manifeste bleiben lesbar.
            _ => {}
        }
    }

    let name = name
        .filter(|n| !n.is_empty())
        .ok_or(tr().manifest_name_missing)?;
    let library = library
        .filter(|l| !l.is_empty())
        .ok_or(tr().manifest_library_missing)?;
    let library = PathBuf::from(library);
    // Die DLL gehört in den Plugin-Ordner; ein Manifest soll nicht auf beliebige
    // Dateien des Systems zeigen können.
    let inside = library
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !inside {
        return Err(tr().manifest_library_outside.into());
    }
    if abi != ABI_VERSION {
        return Err(tr().manifest_abi_mismatch(abi, ABI_VERSION));
    }
    Ok(Manifest {
        name: Localized {
            en: name,
            de: name_de,
        },
        description: Localized {
            en: description,
            de: description_de,
        },
        kind,
        library,
    })
}

/// `"text"` mit `\"` und `\\`, oder ein nacktes Wort/eine Zahl. Ein `#` nach dem Wert
/// leitet einen Kommentar ein.
fn parse_value(raw: &str) -> Option<String> {
    let Some(rest) = raw.strip_prefix('"') else {
        let bare = raw.split('#').next().unwrap_or_default().trim();
        return (!bare.is_empty()).then(|| bare.to_owned());
    };
    let mut out = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    let tail = chars.as_str().trim();
    (tail.is_empty() || tail.starts_with('#')).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_complete_manifest() {
        let manifest = parse_manifest(
            "# Kommentar\n\
             name = \"Normalen \\\"umdrehen\\\"\"\n\
             description = \"Dreht # nichts weg\"  # Kommentar danach\n\
             kind = \"mesh-script\"\n\
             library = \"flip.dll\"\n\
             abi = 1\n\
             future_key = \"wird überlesen\"\n",
        )
        .unwrap();
        assert_eq!(manifest.name.en, "Normalen \"umdrehen\"");
        assert_eq!(manifest.name.de, None);
        assert_eq!(manifest.description.en, "Dreht # nichts weg");
        assert_eq!(manifest.kind, PluginKind::MeshScript);
        assert_eq!(manifest.library, PathBuf::from("flip.dll"));
    }

    #[test]
    fn reads_german_name_and_description() {
        let manifest = parse_manifest(
            "name = \"Flip normals\"
name_de = \"Normalen umdrehen\"
             description = \"Flips\"
description_de = \"Dreht\"
library = \"a.dll\"",
        )
        .unwrap();
        assert_eq!(manifest.name.en, "Flip normals");
        assert_eq!(manifest.name.de.as_deref(), Some("Normalen umdrehen"));
        assert_eq!(manifest.description.de.as_deref(), Some("Dreht"));
        // Ohne englischen Namen kein Plugin: Englisch ist der Rückfall.
        assert!(parse_manifest(
            "name_de = \"a\"
library = \"a.dll\""
        )
        .is_err());
    }

    #[test]
    fn rejects_broken_manifests_with_a_reason() {
        assert!(parse_manifest("library = \"a.dll\"").is_err());
        assert!(parse_manifest("name = \"a\"").is_err());
        assert!(parse_manifest("name = \"a\"\nlibrary = \"a.dll\"\nkind = \"magic\"").is_err());
        assert!(parse_manifest("name = \"a\"\nlibrary = \"a.dll\"\nabi = 99").is_err());
        assert!(parse_manifest("name = \"offen\nlibrary = \"a.dll\"").is_err());
        assert!(parse_manifest("nur text").is_err());
    }

    #[test]
    fn library_must_stay_inside_the_plugin_folder() {
        assert!(parse_manifest("name = \"a\"\nlibrary = \"..\\\\evil.dll\"").is_err());
        assert!(parse_manifest("name = \"a\"\nlibrary = \"C:/Windows/evil.dll\"").is_err());
        assert!(parse_manifest("name = \"a\"\nlibrary = \"bin/ok.dll\"").is_ok());
    }

    #[test]
    fn finds_the_folder_upwards_and_lists_only_folders_with_manifest() {
        let root = std::env::temp_dir().join(format!("mi_plugins_test_{}", std::process::id()));
        let nested = root.join("target").join("release");
        let plugins = root.join(PLUGINS_DIR);
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(plugins.join("good")).unwrap();
        std::fs::create_dir_all(plugins.join("broken")).unwrap();
        std::fs::create_dir_all(plugins.join("no_manifest")).unwrap();
        std::fs::write(
            plugins.join("good").join(MANIFEST_FILE),
            "name = \"Zeta\"\nlibrary = \"good.dll\"\nkind = \"tool\"",
        )
        .unwrap();
        std::fs::write(plugins.join("broken").join(MANIFEST_FILE), "name = ").unwrap();

        assert_eq!(find_plugins_dir(&nested), Some(plugins.clone()));
        let found = scan_dir(&plugins);
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name.en, "broken");
        assert!(found[0].problem.is_some());
        assert_eq!(found[1].name.en, "Zeta");
        assert_eq!(found[1].kind, PluginKind::Tool);
        assert!(found[1].library.ends_with("good/good.dll"));
        assert!(found[1].problem.is_none());
    }
}
