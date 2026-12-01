//! Nachgelagerte Analysen für die Anzeige-Modi. Laufen lazy im Hintergrund, wenn ein
//! Modus zum ersten Mal eingeschaltet wird — wer nur kurz hinschaut, zahlt nichts.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use bytemuck::{Pod, Zeroable};
use glam::Vec3;

use super::Scene;

/// Vertex für Linien-Overlays (Normalen).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LineVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

/// Kantenlisten für Show Wire als Line-List-Indizes in die szenenweite
/// Vertex-Reihenfolge (alle Meshes hintereinander, wie sie auch der GPU-Vertex-Buffer
/// hält). Jede Kante genau einmal; verschweißte Duplikate an harten Kanten liegen
/// deckungsgleich und stören nicht.
pub struct WireEdges {
    /// Alle Dreieckskanten (Triangulierung).
    pub triangles: Vec<u32>,
    /// Nur die Kanten der Original-Polygone (Quads, N-Gons) — wie 3ds Max und Blender.
    /// Ohne Polygon-Information (glTF) identisch mit `triangles`.
    pub polygons: Vec<u32>,
    /// Ende des Abschnitts jedes Meshes in `triangles` bzw. `polygons` (Reihenfolge von
    /// `Scene::meshes`). Damit lassen sich versteckte Meshes beim Zeichnen auslassen,
    /// ohne die Buffer neu zu bauen.
    pub triangle_ends: Vec<u32>,
    pub polygon_ends: Vec<u32>,
}

/// Die zusammenhängenden Bereiche eines je Mesh gegliederten Buffers, die zu sichtbaren
/// Meshes gehören. `ends[i]` ist das Ende des Abschnitts von Mesh `i`; benachbarte
/// sichtbare Meshes verschmelzen zu einem Bereich und damit zu einem Draw-Call.
pub fn visible_ranges(ends: &[u32], hidden: impl Fn(usize) -> bool) -> Vec<Range<u32>> {
    let mut ranges: Vec<Range<u32>> = Vec::new();
    let mut start = 0;
    for (i, &end) in ends.iter().enumerate() {
        if !hidden(i) && end > start {
            match ranges.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => ranges.push(start..end),
            }
        }
        start = end;
    }
    ranges
}

pub fn wire_edges(scene: &Scene) -> WireEdges {
    let total: usize = scene.meshes.iter().map(|m| m.indices.len()).sum();
    let mut edges = WireEdges {
        triangles: Vec::with_capacity(total),
        polygons: Vec::with_capacity(total),
        triangle_ends: Vec::with_capacity(scene.meshes.len()),
        polygon_ends: Vec::with_capacity(scene.meshes.len()),
    };
    let mut base = 0u32;
    for mesh in &scene.meshes {
        // Kanten verbinden nie zwei Meshes; je Mesh zu sammeln hält die Abschnitte
        // zusammenhängend.
        let mut all: HashSet<(u32, u32)> = HashSet::with_capacity(mesh.indices.len());
        let mut polygon: HashSet<(u32, u32)> = HashSet::with_capacity(mesh.indices.len());
        for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
            let flags = mesh.edge_flags.get(t).copied().unwrap_or(0b111);
            for (bit, (a, b)) in [(0, 1), (1, 2), (2, 0)].into_iter().enumerate() {
                let x = tri[a] + base;
                let y = tri[b] + base;
                let edge = (x.min(y), x.max(y));
                all.insert(edge);
                if flags & (1 << bit) != 0 {
                    polygon.insert(edge);
                }
            }
        }
        base += mesh.positions.len() as u32;
        edges
            .triangles
            .extend(all.into_iter().flat_map(|(a, b)| [a, b]));
        edges
            .polygons
            .extend(polygon.into_iter().flat_map(|(a, b)| [a, b]));
        edges.triangle_ends.push(edges.triangles.len() as u32);
        edges.polygon_ends.push(edges.polygons.len() as u32);
    }
    edges
}

/// Vertex der Normalen-Anzeige: Fußpunkt, Farbe und der Weg zur Spitze bei Standardlänge.
/// Am Fuß ist `offset` null. Der Shader rechnet `position + offset * Faktor`, so ändert die
/// Einstellung „Normalenlänge" die Linien ohne neuen Buffer — auch während des Ziehens.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct NormalVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
    pub offset: [f32; 3],
}

pub struct NormalLines {
    pub vertices: Vec<NormalVertex>,
    /// Vertices, die sich eine Position mit einer anderen Normale teilen (harte Kante).
    pub split_count: usize,
    /// Ende des Abschnitts jedes Meshes in `vertices`, wie `WireEdges::triangle_ends`.
    pub mesh_ends: Vec<u32>,
}

const NORMAL_COLOR: [f32; 4] = [0.2, 0.9, 1.0, 1.0];
const SPLIT_COLOR: [f32; 4] = [1.0, 0.45, 0.1, 1.0];

/// Eine Linie pro Vertex entlang seiner Normale. Vertices an derselben Position mit
/// abweichenden Normalen sind "gesplittet" und bekommen die Warnfarbe. Die Länge hier ist
/// die Standardlänge; den Faktor der Einstellung setzt erst der Shader drauf.
pub fn normal_lines(scene: &Scene) -> NormalLines {
    // Länge relativ zur Szene, damit sie bei jedem Maßstab sichtbar bleibt.
    let length = scene.bounds.radius() * 0.02;
    let total: usize = scene.meshes.iter().map(|m| m.positions.len()).sum();
    let mut vertices = Vec::with_capacity(total * 2);
    let mut mesh_ends = Vec::with_capacity(scene.meshes.len());
    let mut split_count = 0;

    for mesh in &scene.meshes {
        let mut groups: HashMap<[u32; 3], Vec<usize>> =
            HashMap::with_capacity(mesh.positions.len());
        for (i, p) in mesh.positions.iter().enumerate() {
            groups
                .entry([p.x.to_bits(), p.y.to_bits(), p.z.to_bits()])
                .or_default()
                .push(i);
        }

        let mut split = vec![false; mesh.positions.len()];
        for members in groups.values() {
            if members.len() < 2 {
                continue;
            }
            let first = mesh.normals[members[0]];
            let differs = members.iter().any(|&i| mesh.normals[i].dot(first) < 0.9995);
            if differs {
                for &i in members {
                    split[i] = true;
                }
                split_count += members.len();
            }
        }

        for (i, (p, n)) in mesh.positions.iter().zip(&mesh.normals).enumerate() {
            let color = if split[i] { SPLIT_COLOR } else { NORMAL_COLOR };
            let offset: Vec3 = *n * length;
            vertices.push(NormalVertex {
                position: p.to_array(),
                color,
                offset: [0.0; 3],
            });
            vertices.push(NormalVertex {
                position: p.to_array(),
                color,
                offset: offset.to_array(),
            });
        }
        mesh_ends.push(vertices.len() as u32);
    }

    NormalLines {
        vertices,
        split_count,
        mesh_ends,
    }
}

/// Hintergrund-Berechnung mit Ergebnis über einen Channel.
pub struct AnalysisJob<T> {
    receiver: mpsc::Receiver<T>,
}

impl<T: Send + 'static> AnalysisJob<T> {
    pub fn spawn(
        name: &str,
        scene: Arc<Scene>,
        compute: impl FnOnce(&Scene) -> T + Send + 'static,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let name = name.to_owned();
        let spawned = thread::Builder::new()
            .name(format!("analysis {name}"))
            .spawn(move || {
                let started = std::time::Instant::now();
                let result = compute(&scene);
                log::info!(
                    "Analyse {name}: {:.0} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
                // Empfänger weg heißt: Tab wurde geschlossen. Kein Fehler.
                let _ = sender.send(result);
            });
        if spawned.is_err() {
            log::error!("Analyse-Thread konnte nicht gestartet werden");
        }
        Self { receiver }
    }

    pub fn poll(&self) -> Option<T> {
        self.receiver.try_recv().ok()
    }
}

/// Zustand einer lazy berechneten Zusatzinformation.
pub enum Lazy<T> {
    NotStarted,
    Pending(AnalysisJob<T>),
    Done,
}

impl<T: Send + 'static> Lazy<T> {
    /// Startet die Berechnung beim ersten Aufruf und liefert das Ergebnis genau einmal,
    /// sobald es da ist.
    pub fn advance(&mut self, start: impl FnOnce() -> AnalysisJob<T>) -> Option<T> {
        match self {
            Lazy::NotStarted => {
                *self = Lazy::Pending(start());
                None
            }
            Lazy::Pending(job) => {
                let result = job.poll();
                if result.is_some() {
                    *self = Lazy::Done;
                }
                result
            }
            Lazy::Done => None,
        }
    }

    pub fn is_pending(&self) -> bool {
        matches!(self, Lazy::Pending(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::primitives;

    #[test]
    fn cube_has_twelve_unique_edges_per_face_pair() {
        let scene = primitives::test_scene();
        let cube = &scene.meshes[1];
        let single = Scene::new(
            vec![primitives::cube(
                cube.id,
                "c",
                cube.sections[0].material,
                1.0,
                Vec3::ZERO,
            )],
            vec![],
        );
        // 6 Seiten × (4 Rand- + 1 Diagonalkante) = 30 Kanten, weil die Seiten eigene
        // Vertices haben und Randkanten pro Seite einmal zählen.
        let edges = wire_edges(&single);
        assert_eq!(edges.triangles.len(), 30 * 2);
        // Die Testwürfel-Seiten sind als Dreiecke gebaut: keine Polygon-Information.
        assert_eq!(edges.polygons.len(), 30 * 2);
    }

    #[test]
    fn per_mesh_sections_cover_the_buffers_in_scene_order() {
        let scene = primitives::test_scene();
        let edges = wire_edges(&scene);
        assert_eq!(edges.triangle_ends.len(), scene.meshes.len());
        assert_eq!(
            edges.triangle_ends.last().copied(),
            Some(edges.triangles.len() as u32)
        );
        assert_eq!(
            edges.polygon_ends.last().copied(),
            Some(edges.polygons.len() as u32)
        );
        // Jede Kante eines Abschnitts zeigt in die Vertices ihres Meshes.
        let (mut start, mut base) = (0usize, 0u32);
        for (mesh, end) in scene.meshes.iter().zip(&edges.triangle_ends) {
            let vertices = base..base + mesh.positions.len() as u32;
            assert!(edges.triangles[start..*end as usize]
                .iter()
                .all(|v| vertices.contains(v)));
            start = *end as usize;
            base = vertices.end;
        }

        let lines = normal_lines(&scene);
        let expected: Vec<u32> = scene
            .meshes
            .iter()
            .scan(0, |sum, m| {
                *sum += 2 * m.positions.len() as u32;
                Some(*sum)
            })
            .collect();
        assert_eq!(lines.mesh_ends, expected);
    }

    #[test]
    fn visible_ranges_skip_hidden_meshes_and_merge_neighbours() {
        let ends = [10, 10, 30, 60, 100];
        let runs = |hidden: &dyn Fn(usize) -> bool| -> Vec<(u32, u32)> {
            visible_ranges(&ends, hidden)
                .into_iter()
                .map(|r| (r.start, r.end))
                .collect()
        };
        assert_eq!(runs(&|_| false), [(0, 100)]);
        assert_eq!(runs(&|i| i == 2), [(0, 10), (30, 100)]);
        assert_eq!(runs(&|i| i == 0 || i == 4), [(10, 60)]);
        assert!(runs(&|_| true).is_empty());
        // Mesh 1 hat keine Kanten: Sein leerer Abschnitt trennt die Nachbarn nicht.
        assert_eq!(runs(&|i| i == 1), [(0, 100)]);
    }

    #[test]
    fn cube_vertices_are_all_split_sphere_vertices_are_not() {
        let scene = primitives::test_scene();
        let cube_only = Scene::new(
            vec![primitives::cube(
                scene.meshes[1].id,
                "c",
                scene.meshes[1].sections[0].material,
                1.0,
                Vec3::ZERO,
            )],
            vec![],
        );
        let lines = normal_lines(&cube_only);
        assert_eq!(lines.vertices.len(), 24 * 2);
        assert_eq!(lines.split_count, 24);

        let sphere_only = Scene::new(
            vec![primitives::uv_sphere(
                scene.meshes[2].id,
                "s",
                scene.meshes[2].sections[0].material,
                1.0,
                Vec3::ZERO,
                16,
                8,
            )],
            vec![],
        );
        // Die Naht teilt Positionen mit identischen Normalen: kein Split.
        assert_eq!(normal_lines(&sphere_only).split_count, 0);
    }
}
