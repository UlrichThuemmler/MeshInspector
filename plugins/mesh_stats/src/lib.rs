//! Example plugin of the kind "function" with its own panel: mesh statistics.
//!
//! Shows what the panel API offers (text, checkbox, combo, button, statistic rows) and
//! how expensive work moves into a background job: `ui` only draws the last result,
//! `run` computes it. The scene revision tells the panel when the result is stale.

use std::collections::HashMap;

use meshinspector_plugin::{export_plugin, tr, Job, MeshView, Plugin, Scene, Ui};

/// Unit names (English, German), scale from meters, area symbol.
const UNITS: [(&str, &str, f64, &str); 3] = [
    ("Meters", "Meter", 1.0, "m²"),
    ("Centimeters", "Zentimeter", 100.0, "cm²"),
    ("Millimeters", "Millimeter", 1000.0, "mm²"),
];

#[derive(Default, Clone, PartialEq)]
struct Stats {
    meshes: usize,
    triangles: usize,
    vertices: usize,
    /// Surface area in square meters.
    area: f64,
    /// Sum of the triangle areas in UV space; 1.0 = the unit square used exactly once.
    uv_area: f64,
    open_edges: usize,
    degenerate: usize,
}

#[derive(Default)]
struct MeshStats {
    only_selected: bool,
    unit: u32,
    /// Result of the last job and the scene state it belongs to.
    result: Option<Stats>,
    computed_for: Option<Target>,
    /// What the last job was started for, so a failed attempt is not retried each frame.
    requested_for: Option<Target>,
}

/// Scene revision and the selected meshes the statistics cover (empty = whole scene).
type Target = (u64, Vec<u32>);

impl MeshStats {
    fn target(&self, scene: &Scene) -> Target {
        let selected = if self.only_selected {
            scene.selected_meshes()
        } else {
            Vec::new()
        };
        (scene.revision(), selected)
    }
}

impl Plugin for MeshStats {
    fn ui(&mut self, ui: &Ui) {
        let scene = ui.scene();
        if scene.revision() == 0 {
            ui.label(tr("No mesh loaded.", "Kein Mesh geladen."));
            return;
        }

        ui.checkbox(
            tr("Selection only", "Nur Selektion"),
            &mut self.only_selected,
        );
        let names: Vec<&str> = UNITS.iter().map(|unit| tr(unit.0, unit.1)).collect();
        ui.combo(tr("Unit", "Einheit"), &mut self.unit, &names);

        // What the statistics should describe right now. If it differs from what was
        // computed, start a job — once; the button covers a manual refresh.
        let target = self.target(&scene);
        let stale = self.computed_for.as_ref() != Some(&target);
        if (stale && self.requested_for.as_ref() != Some(&target))
            || ui.button(tr("Recalculate", "Neu berechnen"))
        {
            self.requested_for = Some(target.clone());
            ui.start_job(0);
        }

        ui.separator();
        let Some(stats) = &self.result else {
            ui.label(tr("Calculating…", "Wird berechnet…"));
            return;
        };
        let (_, _, scale, unit) = UNITS[(self.unit as usize).min(UNITS.len() - 1)];
        match target.1.as_slice() {
            [] => ui.heading(tr("Whole scene", "Ganze Szene")),
            [index] => ui.heading(scene.mesh(*index).map_or("Mesh", |m| m.name)),
            several => ui.heading(&format!(
                "{} {}",
                several.len(),
                tr("selected meshes", "selektierte Meshes")
            )),
        }
        ui.stat("Meshes", &stats.meshes.to_string());
        ui.stat(tr("Triangles", "Dreiecke"), &stats.triangles.to_string());
        ui.stat("Vertices", &stats.vertices.to_string());
        ui.stat(
            tr("Surface area", "Oberfläche"),
            &format!("{:.3} {unit}", stats.area * scale * scale),
        );
        ui.stat(
            tr("UV area (sum)", "UV-Fläche (Summe)"),
            &format!("{:.1} %", stats.uv_area * 100.0),
        );
        ui.stat(
            tr("Open edges", "Offene Kanten"),
            &stats.open_edges.to_string(),
        );
        ui.stat(
            tr("Degenerate triangles", "Degenerierte Dreiecke"),
            &stats.degenerate.to_string(),
        );
        if stale {
            ui.label(tr(
                "Values belong to the previous state.",
                "Werte gehören zum vorherigen Stand.",
            ));
        }
    }

    fn run(&mut self, _action: u32, job: &Job) {
        let scene = job.scene();
        // The snapshot carries the selection from the moment the job was started.
        let target = self.target(&scene);
        let selected = &target.1;
        let count = scene.mesh_count();
        let mut stats = Stats::default();

        for mesh in scene.meshes() {
            if job.cancelled() {
                return;
            }
            if !selected.is_empty() && !selected.contains(&mesh.index) {
                continue;
            }
            job.progress(mesh.index as f32 / count as f32, mesh.name);
            accumulate(&mut stats, &mesh);
        }
        self.result = Some(stats);
        self.computed_for = Some(target);
    }
}

fn accumulate(stats: &mut Stats, mesh: &MeshView) {
    stats.meshes += 1;
    stats.triangles += mesh.triangle_count();
    stats.vertices += mesh.positions.len();

    // Vertices are split at UV seams and hard edges, so edges are matched by position:
    // an edge used by exactly one triangle is a real border of the surface.
    let mut welded: HashMap<[u32; 3], u32> = HashMap::new();
    let point_ids: Vec<u32> = mesh
        .positions
        .iter()
        .map(|p| {
            let next = welded.len() as u32;
            *welded.entry(p.map(f32::to_bits)).or_insert(next)
        })
        .collect();
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();

    for triangle in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [triangle[0], triangle[1], triangle[2]].map(|i| i as usize);
        let area = triangle_area(mesh.positions[a], mesh.positions[b], mesh.positions[c]);
        stats.area += area;
        if area <= f64::EPSILON {
            stats.degenerate += 1;
        }
        let (ua, ub, uc) = (mesh.uvs[a], mesh.uvs[b], mesh.uvs[c]);
        stats.uv_area += 0.5
            * ((ub[0] - ua[0]) as f64 * (uc[1] - ua[1]) as f64
                - (uc[0] - ua[0]) as f64 * (ub[1] - ua[1]) as f64)
                .abs();
        for (x, y) in [(a, b), (b, c), (c, a)] {
            let (x, y) = (point_ids[x], point_ids[y]);
            *edges.entry((x.min(y), x.max(y))).or_default() += 1;
        }
    }
    stats.open_edges += edges.values().filter(|&&uses| uses == 1).count();
}

fn triangle_area(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> f64 {
    let u = [0, 1, 2].map(|i| (b[i] - a[i]) as f64);
    let v = [0, 1, 2].map(|i| (c[i] - a[i]) as f64);
    let cross = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt()
}

export_plugin!(MeshStats);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_right_triangle_has_half_a_square_meter() {
        let area = triangle_area([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        assert!((area - 0.5).abs() < 1e-12);
    }
}
