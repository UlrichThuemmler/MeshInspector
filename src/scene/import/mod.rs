//! Datei-Import. Läuft komplett im Worker-Thread; der Main-Thread sieht nur den
//! `ImportJob` und pollt ihn einmal pro Frame.
//!
//! Ablauf: Datei mappen → Format-Loader liefert `RawScene` (unindizierte Ecken pro
//! Dreieck, nach Material sortiert) → `finalize` ergänzt fehlende Normalen und UVs,
//! berechnet MikkTSpace-Tangenten und verschweißt identische Ecken zu indizierten
//! Vertices. Die Nachbearbeitung läuft über alle Meshes parallel.

pub mod fbx;
pub mod gltf;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use glam::{Vec2, Vec3, Vec4};
use rayon::prelude::*;

use super::tangents;
use super::{MaterialId, MaterialSlot, Mesh, MeshId, MeshSection, Scene};
use crate::i18n::tr;

/// Die Texte entstehen erst beim Anzeigen (`Display`), in der dann aktiven Sprache: Ein
/// Fehler-Tab bleibt stehen und soll eine Sprachumschaltung mitmachen. Deshalb eigene
/// Varianten für unsere glTF-Meldungen statt fertiger Strings; `Fbx`/`Gltf` tragen nur
/// noch Texte der Bibliotheken (englisch).
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{}", tr().file_unreadable(&.0.to_string()))]
    Io(#[from] std::io::Error),
    #[error("{}", tr().unsupported_format(.0))]
    UnsupportedFormat(String),
    #[error("FBX: {0}")]
    Fbx(String),
    #[error("glTF: {0}")]
    Gltf(String),
    #[error("glTF: {}", tr().gltf_index_out_of_range(.0))]
    GltfIndexOutOfRange(String),
    #[error("glTF: {}", tr().glb_without_bin)]
    GlbWithoutBin,
    #[error("glTF: {}", tr().data_uri_without_payload)]
    DataUriWithoutPayload,
    #[error("glTF: {}", tr().buffer_too_short(*.index, *.actual, *.declared))]
    BufferTooShort {
        index: usize,
        actual: usize,
        declared: usize,
    },
    #[error("{}", tr().import_empty)]
    Empty,
    #[error("{}", tr().import_aborted)]
    Aborted,
}

/// Index-Bereich in den Ecken eines `RawMesh`, der zu einem Material gehört.
pub struct RawSection {
    pub material: MaterialId,
    pub first_corner: u32,
    pub corner_count: u32,
}

/// Rohdaten eines Meshes direkt aus dem Loader: drei Ecken pro Dreieck, unindiziert,
/// bereits in Weltkoordinaten (Y-up, Meter) und mit UV-Ursprung oben links.
pub struct RawMesh {
    pub name: String,
    pub positions: Vec<Vec3>,
    pub normals: Option<Vec<Vec3>>,
    pub uvs: Option<Vec<Vec2>>,
    pub sections: Vec<RawSection>,
    /// Polygonkanten-Maske je Dreieck, siehe `Mesh::edge_flags`.
    pub edge_flags: Vec<u8>,
    /// Polygone der Quelldatei.
    pub polygons: u32,
}

pub struct RawScene {
    pub meshes: Vec<RawMesh>,
    /// Materialnamen, indiziert über `MaterialId`.
    pub materials: Vec<String>,
}

/// Datei nur lesend in den Speicher mappen statt sie zu lesen. Die einzige Stelle mit
/// `Mmap::map` — Import und HDRI-Laden (`hdri::load`) gehen beide hierüber.
pub fn map_file(path: &Path) -> std::io::Result<memmap2::Mmap> {
    let file = std::fs::File::open(path)?;
    // SAFETY: Die Datei wird nur gelesen, und das Mapping lebt nur für die Dauer eines
    // Ladevorgangs. Verändert ein anderer Prozess die Datei währenddessen, ist das
    // Ergebnis ein fehlerhafter Import, kein Speicherfehler — alle Decoder (ufbx, gltf,
    // image) prüfen ihre Eingaben.
    unsafe { memmap2::Mmap::map(&file) }
}

pub fn import_file(path: &Path) -> Result<Scene, ImportError> {
    let mapped = map_file(path)?;

    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    let raw = match extension.as_str() {
        "fbx" => fbx::load(&mapped)?,
        "gltf" | "glb" => gltf::load(&mapped, path)?,
        other => return Err(ImportError::UnsupportedFormat(other.to_owned())),
    };

    finalize(raw)
}

fn finalize(raw: RawScene) -> Result<Scene, ImportError> {
    // Erst sequenziell filtern, damit die IDs lückenlos sind und `enumerate` auf
    // einem indizierbaren Parallel-Iterator läuft.
    let kept: Vec<RawMesh> = raw
        .meshes
        .into_iter()
        .filter(|m| m.positions.len() >= 3)
        .collect();
    let meshes: Vec<Mesh> = kept
        .into_par_iter()
        .enumerate()
        .map(|(i, m)| build_mesh(MeshId(i as u32), m))
        .collect();

    if meshes.is_empty() {
        return Err(ImportError::Empty);
    }

    let materials = raw
        .materials
        .into_iter()
        .enumerate()
        .map(|(i, name)| MaterialSlot::empty(MaterialId(i as u32), name))
        .collect();

    Ok(Scene::new(meshes, materials))
}

/// Auch der Weg für Meshes aus Plugins (`plugin/mesh.rs`): dieselben Tangenten und
/// dasselbe Verschweißen wie beim Import, damit beides gleich aussieht.
pub(crate) fn build_mesh(id: MeshId, raw: RawMesh) -> Mesh {
    let corner_count = raw.positions.len();
    let normals = raw.normals.unwrap_or_else(|| flat_normals(&raw.positions));
    let uvs = raw.uvs.unwrap_or_else(|| vec![Vec2::ZERO; corner_count]);
    let tangents = tangents::generate(&raw.positions, &normals, &uvs);

    let mut mesh = weld(
        id,
        raw.name,
        &raw.positions,
        &normals,
        &uvs,
        &tangents,
        raw.sections,
    );
    // Die Ecken-Reihenfolge ist die Index-Reihenfolge, die Maske je Dreieck bleibt gültig.
    let tri_count = mesh.indices.len() / 3;
    mesh.edge_flags = raw.edge_flags;
    mesh.edge_flags.resize(tri_count, 0b111);
    mesh.polygons = raw
        .polygons
        .max(1)
        .min(tri_count as u32)
        .max(if tri_count == 0 { 0 } else { 1 });
    if raw.polygons == 0 {
        mesh.polygons = tri_count as u32;
    }
    mesh
}

/// Eine Normale pro Dreieck, auf alle drei Ecken kopiert. Nur für Dateien ohne
/// eigene Normalen; harte Kanten überall, aber besser als gar keine Beleuchtung.
fn flat_normals(positions: &[Vec3]) -> Vec<Vec3> {
    let mut normals = Vec::with_capacity(positions.len());
    for tri in positions.chunks_exact(3) {
        let n = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero();
        normals.extend([n; 3]);
    }
    normals
}

/// Verschweißt bit-identische Ecken (Position, Normale, UV, Tangente) zu einem Vertex.
/// Die Ecken-Reihenfolge bleibt die Index-Reihenfolge, deshalb übertragen sich die
/// Material-Abschnitte 1:1.
fn weld(
    id: MeshId,
    name: String,
    positions: &[Vec3],
    normals: &[Vec3],
    uvs: &[Vec2],
    tangents: &[Vec4],
    sections: Vec<RawSection>,
) -> Mesh {
    let corner_count = positions.len();
    let mut lookup: HashMap<[u32; 12], u32> = HashMap::with_capacity(corner_count);
    let mut indices = Vec::with_capacity(corner_count);
    let mut out_positions = Vec::new();
    let mut out_normals = Vec::new();
    let mut out_uvs = Vec::new();
    let mut out_tangents = Vec::new();

    for i in 0..corner_count {
        let (p, n, uv, t) = (positions[i], normals[i], uvs[i], tangents[i]);
        let key = [
            p.x.to_bits(),
            p.y.to_bits(),
            p.z.to_bits(),
            n.x.to_bits(),
            n.y.to_bits(),
            n.z.to_bits(),
            uv.x.to_bits(),
            uv.y.to_bits(),
            t.x.to_bits(),
            t.y.to_bits(),
            t.z.to_bits(),
            t.w.to_bits(),
        ];
        let index = *lookup.entry(key).or_insert_with(|| {
            out_positions.push(p);
            out_normals.push(n);
            out_uvs.push(uv);
            out_tangents.push(t);
            (out_positions.len() - 1) as u32
        });
        indices.push(index);
    }

    let sections = sections
        .into_iter()
        .map(|s| MeshSection {
            material: s.material,
            first_index: s.first_corner,
            index_count: s.corner_count,
        })
        .collect();

    Mesh {
        id,
        name,
        positions: out_positions,
        normals: out_normals,
        tangents: out_tangents,
        uvs: out_uvs,
        edge_flags: vec![0b111; indices.len() / 3],
        polygons: (indices.len() / 3) as u32,
        indices,
        sections,
    }
}

/// Ein laufender Import. Das Ergebnis kommt über einen Channel zurück.
pub struct ImportJob {
    receiver: mpsc::Receiver<Result<Scene, ImportError>>,
}

impl ImportJob {
    pub fn spawn(path: PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let sender_for_failure = sender.clone();
        let spawned = thread::Builder::new()
            .name(format!("import {name}"))
            .spawn(move || {
                let started = std::time::Instant::now();
                let result = import_file(&path);
                if let Ok(scene) = &result {
                    let stats = scene.stats();
                    log::info!(
                        "{}: {} Meshes, {} Tris in {:.0} ms",
                        path.display(),
                        stats.meshes,
                        stats.tris,
                        started.elapsed().as_secs_f64() * 1000.0
                    );
                }
                // Empfänger weg heißt: Tab wurde vor dem Ende geschlossen. Kein Fehler.
                let _ = sender.send(result);
            });
        if let Err(e) = spawned {
            let _ = sender_for_failure.send(Err(ImportError::Io(e)));
        }
        Self { receiver }
    }

    /// Liefert das Ergebnis genau einmal, sobald es da ist. Blockiert nie.
    pub fn poll(&self) -> Option<Result<Scene, ImportError>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(ImportError::Aborted)),
        }
    }
}

/// Dekodiert `%XX`-Sequenzen in URIs, wie sie glTF für Dateinamen mit Sonderzeichen nutzt.
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &input[i + 1..i + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("plain.bin"), "plain.bin");
        assert_eq!(
            percent_decode("mit%20Leerzeichen.bin"),
            "mit Leerzeichen.bin"
        );
        assert_eq!(percent_decode("kaputt%2"), "kaputt%2");
    }

    #[test]
    fn welding_merges_identical_corners() {
        let p = Vec3::new(1.0, 2.0, 3.0);
        let positions = vec![p, p, Vec3::ZERO];
        let normals = vec![Vec3::Y; 3];
        let uvs = vec![Vec2::ZERO; 3];
        let tangents = vec![Vec4::new(1.0, 0.0, 0.0, 1.0); 3];
        let sections = vec![RawSection {
            material: MaterialId(0),
            first_corner: 0,
            corner_count: 3,
        }];
        let mesh = weld(
            MeshId(0),
            "t".into(),
            &positions,
            &normals,
            &uvs,
            &tangents,
            sections,
        );
        assert_eq!(mesh.positions.len(), 2);
        assert_eq!(mesh.indices, vec![0, 0, 1]);
    }

    #[test]
    fn flat_normals_point_up_for_ccw_ground_triangle() {
        let tri = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(1.0, 0.0, 0.0),
        ];
        let n = flat_normals(&tri);
        assert_eq!(n.len(), 3);
        assert!((n[0] - Vec3::Y).length() < 1e-6);
    }
}
