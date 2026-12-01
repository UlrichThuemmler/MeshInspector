//! UV generation on the full-resolution mesh: seams → charts → flattening → packing.
//!
//! The charts follow the user's seams. A chart that cannot be flattened acceptably
//! (closed surface, flips, too much distortion) is either reported — nothing is
//! generated then — or, if the user allowed it, subdivided by additional automatic
//! cuts, which the report counts separately.

use std::collections::HashMap;

use meshinspector_plugin::{language, tr, Language};

use crate::charts::{self, Chart, Topology};
use crate::math;
use crate::mesh::{WorkMesh, NONE};
use crate::pack;
use crate::unwrap::{self, Quality, Uv};

#[derive(Clone, Debug)]
pub struct UvSettings {
    /// Add automatic cuts where a chart cannot be flattened acceptably.
    pub auto_complete: bool,
    /// Largest angle between a face and the direction of its automatic chart, degrees.
    pub cone_angle: f32,
    /// Largest accepted mean distortion of a chart (1 = none).
    pub max_distortion: f32,
    pub padding_px: f32,
    pub texture_size: u32,
}

impl Default for UvSettings {
    fn default() -> Self {
        Self {
            auto_complete: true,
            cone_angle: 66.0,
            max_distortion: 2.0,
            padding_px: 4.0,
            texture_size: 2048,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct UvReport {
    pub charts: usize,
    /// Charts as the user's seams and the open borders define them.
    pub user_charts: usize,
    /// How many of those had to be subdivided automatically.
    pub auto_split: usize,
    pub user_seam_length: f32,
    pub auto_seam_length: f32,
    /// Share of the UV square covered by charts.
    pub occupancy: f32,
    pub angle_mean: f32,
    pub angle_max: f32,
    pub area_mean: f32,
    pub area_max: f32,
    pub flipped: usize,
    /// Charts that overlap themselves.
    pub overlapping: usize,
    /// Texels per unit of length at the chosen texture size.
    pub texel_density: f32,
}

pub struct UvResult {
    /// The input mesh with new wedges: split along all chart borders, with UVs.
    pub mesh: WorkMesh,
    /// Chart index per triangle (same triangle order as the input).
    pub tri_chart: Vec<u32>,
    pub report: UvReport,
}

#[derive(Debug)]
pub enum UvError {
    Cancelled,
    /// Charts that need more seams, as messages for the user.
    NeedsSeams(Vec<String>),
}

struct Flattened {
    chart: Chart,
    uv: Vec<Uv>,
    quality: Quality,
}

fn user_iterations(vertices: usize) -> usize {
    ((vertices as f64).sqrt() * 40.0).clamp(500.0, 6000.0) as usize
}

fn refine_iterations(vertices: usize) -> usize {
    ((vertices as f64).sqrt() * 4.0).clamp(40.0, 400.0) as usize
}

/// Generates UVs for `mesh`. `seams` are edges between point ids. `progress` receives
/// a fraction and a label and returns false to cancel.
pub fn generate(
    mesh: &WorkMesh,
    seams: &[(u32, u32)],
    settings: &UvSettings,
    progress: &mut dyn FnMut(f32, &str) -> bool,
) -> Result<UvResult, UvError> {
    if !progress(0.0, tr("Topology", "Topologie")) {
        return Err(UvError::Cancelled);
    }
    let mut topology = Topology::new(mesh, seams);
    let mut labels = Vec::new();
    let user = charts::user_charts(mesh, &mut topology, &mut labels, 8);
    let mut next_label = user.len() as u32;
    let cos_limit = settings.cone_angle.clamp(10.0, 85.0).to_radians().cos();
    let max_distortion = f64::from(settings.max_distortion.max(1.0));

    let mut scratch = vec![0u32; mesh.tris.len()];
    let mut finals: Vec<Flattened> = Vec::new();
    let mut problems = Vec::new();
    let mut report = UvReport {
        user_charts: user.len(),
        ..UvReport::default()
    };
    let total = mesh.tris.len().max(1) as f32;
    let mut done = 0usize;

    for (index, tris) in user.into_iter().enumerate() {
        let size = tris.len();
        let fraction = 0.05 + 0.75 * done as f32 / total;
        if !progress(fraction, tr("Unfolding islands", "Inseln entfalten")) {
            return Err(UvError::Cancelled);
        }
        let chart = charts::build_chart(mesh, &topology, &labels, tris, &mut scratch);
        let has_user_seam = chart.tris.iter().any(|&t| topology.seam[t as usize] != 0);
        let mean = unwrap::mean_normal(mesh, &chart);
        let facing = chart_facing(mesh, &chart);

        // A surface that wraps around and that the user never cut cannot become one
        // island; trying would only cost time.
        let hopeless = chart.boundary_edges == 0 || (!has_user_seam && facing < 0.3);
        let mut accepted = None;
        let mut reason = tr(
            "closed surface without a cut",
            "geschlossene Fläche ohne Schnitt",
        )
        .to_owned();
        if !hopeless {
            let start = unwrap::project(mesh, &chart, mean);
            let iterations = user_iterations(chart.vert_point.len());
            let mut ticks = 0u32;
            let mut keep_going = || {
                ticks += 1;
                progress(fraction, tr("Unfolding islands", "Inseln entfalten"))
            };
            let Some(uv) = unwrap::lscm(mesh, &chart, start, iterations, &mut keep_going) else {
                return Err(UvError::Cancelled);
            };
            let quality = unwrap::quality(mesh, &chart, &uv);
            if quality.usable(max_distortion) {
                accepted = Some((uv, quality));
            } else if quality.flipped > 0 || quality.overlap >= 0.002 {
                reason = format!(
                    "{} {}, {:.1} % {}",
                    quality.flipped,
                    tr("flipped triangles", "gespiegelte Dreiecke"),
                    quality.overlap * 100.0,
                    tr("overlap", "Überlappung")
                );
            } else {
                reason = match language() {
                    Language::En => format!(
                        "distortion {:.2} (angle) / {:.2} (area), allowed {:.2}",
                        quality.angle_mean, quality.area_mean, max_distortion
                    ),
                    Language::De => format!(
                        "Verzerrung {:.2} (Winkel) / {:.2} (Fläche), erlaubt {:.2}",
                        quality.angle_mean, quality.area_mean, max_distortion
                    ),
                };
            }
        }

        match accepted {
            Some((uv, quality)) => finals.push(Flattened { chart, uv, quality }),
            None if !settings.auto_complete => {
                problems.push(format!(
                    "{} {} ({size} {}): {reason}",
                    tr("Island", "Insel"),
                    index + 1,
                    tr("triangles", "Dreiecke")
                ));
            }
            None => {
                report.auto_split += 1;
                let split = charts::auto_split(
                    mesh,
                    &topology,
                    &mut labels,
                    &mut next_label,
                    &chart.tris,
                    cos_limit,
                    &mut scratch,
                );
                // A region can face one direction everywhere and still wind around a
                // hole so that its projection overlaps itself; such a region is split
                // again with a narrower cone, a few times at most.
                let mut queue: Vec<(charts::SplitChart, u32)> =
                    split.into_iter().map(|sub| (sub, 0)).collect();
                while let Some((sub, depth)) = queue.pop() {
                    if !progress(
                        fraction,
                        tr(
                            "Splitting islands automatically",
                            "Inseln automatisch unterteilen",
                        ),
                    ) {
                        return Err(UvError::Cancelled);
                    }
                    let sub_axis = sub.axis;
                    let chart =
                        charts::build_chart(mesh, &topology, &labels, sub.tris, &mut scratch);
                    let start = unwrap::project(mesh, &chart, sub.axis);
                    let iterations = refine_iterations(chart.vert_point.len());
                    let Some(refined) =
                        unwrap::lscm(mesh, &chart, start.clone(), iterations, &mut || true)
                    else {
                        return Err(UvError::Cancelled);
                    };
                    let refined_quality = unwrap::quality(mesh, &chart, &refined);
                    // The projection is free of flips by construction; the conformal
                    // refinement only replaces it where it is at least as sound.
                    let (uv, quality) =
                        if refined_quality.flipped == 0 && refined_quality.overlap < 0.002 {
                            (refined, refined_quality)
                        } else {
                            let quality = unwrap::quality(mesh, &chart, &start);
                            (start, quality)
                        };
                    if quality.overlap >= 0.002 && depth < 3 && chart.tris.len() > 1 {
                        let narrower = settings.cone_angle.clamp(10.0, 85.0)
                            * f32::powi(0.6, depth as i32 + 1);
                        let parts = charts::auto_split(
                            mesh,
                            &topology,
                            &mut labels,
                            &mut next_label,
                            &chart.tris,
                            narrower.to_radians().cos(),
                            &mut scratch,
                        );
                        if parts.len() > 1 {
                            queue.extend(parts.into_iter().map(|part| (part, depth + 1)));
                            continue;
                        }
                    }
                    if quality.overlap >= 0.002 && chart.tris.len() > 1 {
                        // Narrower cones did not help: the region winds around a hole.
                        // Halving it always ends.
                        let axis = sub_axis;
                        let pieces = charts::bisect(
                            mesh,
                            &topology,
                            &mut labels,
                            &mut next_label,
                            &chart.tris,
                        );
                        queue.extend(
                            pieces
                                .into_iter()
                                .map(|tris| (charts::SplitChart { tris, axis }, depth)),
                        );
                        continue;
                    }
                    finals.push(Flattened { chart, uv, quality });
                }
            }
        }
        done += size;
    }
    if !problems.is_empty() {
        return Err(UvError::NeedsSeams(problems));
    }

    if !progress(0.8, tr("Packing islands", "Inseln packen")) {
        return Err(UvError::Cancelled);
    }
    // Same texel density everywhere: one unit of surface = one unit of UV, then pack.
    let mut sizes = Vec::with_capacity(finals.len());
    for flat in &mut finals {
        let density = if flat.quality.area_uv > 0.0 {
            (flat.quality.area_3d / flat.quality.area_uv).sqrt()
        } else {
            1.0
        };
        for p in &mut flat.uv {
            *p = [p[0] * density, p[1] * density];
        }
        sizes.push(pack::fit_to_box(&mut flat.uv));
    }
    let texture = settings.texture_size.max(1) as f64;
    let padding = f64::from(settings.padding_px.max(0.0)) / texture;
    let packing = pack::pack(&sizes, padding);

    if !progress(0.9, tr("Writing the UV map", "UV-Map schreiben")) {
        return Err(UvError::Cancelled);
    }
    let mut out = WorkMesh {
        name: mesh.name.clone(),
        points: mesh.points.clone(),
        tris: vec![[NONE; 3]; mesh.tris.len()],
        tri_material: mesh.tri_material.clone(),
        has_uv: true,
        ..WorkMesh::default()
    };
    let mut tri_chart = vec![NONE; mesh.tris.len()];
    let mut total_3d = 0.0;
    for (index, flat) in finals.iter().enumerate() {
        let offset = packing.offsets[index];
        let mut wedges: HashMap<(u32, u32), u32> = HashMap::with_capacity(flat.uv.len());
        for (local, &tri) in flat.chart.tris.iter().enumerate() {
            tri_chart[tri as usize] = index as u32;
            for i in 0..3 {
                let source = mesh.tris[tri as usize][i];
                let vertex = flat.chart.local_tris[local][i];
                let wedge = *wedges.entry((source, vertex)).or_insert_with(|| {
                    let p = flat.uv[vertex as usize];
                    out.wedge_point.push(mesh.wedge_point[source as usize]);
                    out.wedge_normal.push(mesh.wedge_normal[source as usize]);
                    // Host convention: UV origin top-left.
                    out.wedge_uv.push([
                        (p[0] * packing.scale + offset[0]) as f32,
                        (1.0 - (p[1] * packing.scale + offset[1])) as f32,
                    ]);
                    (out.wedge_point.len() - 1) as u32
                });
                out.tris[tri as usize][i] = wedge;
            }
        }
        let q = &flat.quality;
        total_3d += q.area_3d;
        report.angle_mean += (q.angle_mean * q.area_3d) as f32;
        report.area_mean += (q.area_mean * q.area_3d) as f32;
        report.angle_max = report.angle_max.max(q.angle_max as f32);
        report.area_max = report.area_max.max(q.area_max as f32);
        report.flipped += q.flipped;
        report.overlapping += usize::from(q.overlap >= 0.002);
        report.occupancy += (q.area_3d * packing.scale * packing.scale) as f32;
    }
    if total_3d > 0.0 {
        report.angle_mean /= total_3d as f32;
        report.area_mean /= total_3d as f32;
    }
    // Triangles without a chart (degenerate input) get a wedge of their own, so every
    // index stays valid.
    for (tri, wedges) in out.tris.iter_mut().enumerate() {
        for (i, wedge) in wedges.iter_mut().enumerate() {
            if *wedge == NONE {
                let source = mesh.tris[tri][i];
                out.wedge_point.push(mesh.wedge_point[source as usize]);
                out.wedge_normal.push(mesh.wedge_normal[source as usize]);
                out.wedge_uv.push([0.0, 0.0]);
                *wedge = (out.wedge_point.len() - 1) as u32;
            }
        }
    }

    report.charts = finals.len();
    report.texel_density = (packing.scale * texture) as f32;
    for tri in 0..mesh.tris.len() {
        let p = mesh.tri_positions(tri);
        for i in 0..3 {
            let neighbor = topology.neighbors[tri][i];
            if neighbor != NONE && (neighbor as usize) < tri {
                continue;
            }
            let length = math::distance(p[i], p[(i + 1) % 3]);
            if topology.seam[tri] & (1 << i) != 0 {
                report.user_seam_length += length;
            } else if neighbor != NONE && labels[neighbor as usize] != labels[tri] {
                report.auto_seam_length += length;
            }
        }
    }
    progress(1.0, tr("UV map done", "UV-Map fertig"));
    Ok(UvResult {
        mesh: out,
        tri_chart,
        report,
    })
}

/// 1 for a chart whose faces all look the same way, 0 for one that wraps around.
fn chart_facing(mesh: &WorkMesh, chart: &Chart) -> f32 {
    let mut sum = [0.0f32; 3];
    let mut area = 0.0;
    for tri in &chart.local_tris {
        let [a, b, c] = tri.map(|v| mesh.points[chart.vert_point[v as usize] as usize]);
        let normal = math::tri_normal(a, b, c);
        sum = math::add(sum, normal);
        area += math::length(normal);
    }
    if area > 0.0 {
        math::length(sum) / area
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{shapes, SEAM};

    fn generate_ok(mesh: &WorkMesh, seams: &[(u32, u32)], settings: &UvSettings) -> UvResult {
        generate(mesh, seams, settings, &mut |_, _| true).expect("uv generation")
    }

    fn assert_valid(result: &UvResult) {
        for uv in &result.mesh.wedge_uv {
            assert!(uv[0].is_finite() && uv[1].is_finite());
            assert!(
                (0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1]),
                "{uv:?}"
            );
        }
        assert_eq!(result.report.flipped, 0);
        assert_eq!(result.report.overlapping, 0);
        // Host convention (v down): front faces have negative signed UV area.
        for tri in &result.mesh.tris {
            let [a, b, c] = tri.map(|w| result.mesh.wedge_uv[w as usize]);
            assert!(math::uv_area(a, b, c) <= 0.0);
        }
    }

    fn equator(rings: usize, segments: usize) -> Vec<(u32, u32)> {
        let first = 1 + (rings as u32 / 2 - 1) * segments as u32;
        (0..segments as u32)
            .map(|s| (first + s, first + (s + 1) % segments as u32))
            .collect()
    }

    #[test]
    fn closed_surface_without_seams_needs_seams_or_permission() {
        let mesh = shapes::sphere(16, 24, 0.0);
        let strict = UvSettings {
            auto_complete: false,
            ..UvSettings::default()
        };
        match generate(&mesh, &[], &strict, &mut |_, _| true) {
            Err(UvError::NeedsSeams(problems)) => assert_eq!(problems.len(), 1),
            other => panic!("expected NeedsSeams, got {:?}", other.map(|r| r.report)),
        }
        let result = generate_ok(&mesh, &[], &UvSettings::default());
        assert_valid(&result);
        assert_eq!(result.report.user_charts, 1);
        assert_eq!(result.report.auto_split, 1);
        assert!(result.report.charts >= 4);
        assert!(result.report.auto_seam_length > 0.0);
        assert_eq!(result.report.user_seam_length, 0.0);
    }

    #[test]
    fn user_seam_defines_the_islands() {
        let (rings, segments) = (24, 32);
        let mesh = shapes::sphere(rings, segments, 0.0);
        let seams = equator(rings, segments);
        let settings = UvSettings {
            auto_complete: false,
            max_distortion: 3.0,
            ..UvSettings::default()
        };
        let result = generate_ok(&mesh, &seams, &settings);
        assert_valid(&result);
        assert_eq!(result.report.charts, 2);
        assert_eq!(result.report.auto_split, 0);
        assert_eq!(result.report.auto_seam_length, 0.0);

        // The only UV seams of the result are the painted equator edges.
        let painted: std::collections::HashSet<u64> =
            seams.iter().map(|&(a, b)| charts::edge_key(a, b)).collect();
        let found: std::collections::HashSet<u64> = result
            .mesh
            .feature_edges(false)
            .iter()
            .filter(|e| e.kind & SEAM != 0)
            .map(|e| charts::edge_key(e.a, e.b))
            .collect();
        assert_eq!(found, painted);
    }

    #[test]
    fn texel_density_is_uniform_across_islands() {
        let mesh = shapes::sphere(24, 32, 0.0);
        let result = generate_ok(&mesh, &[], &UvSettings::default());
        // UV area per chart divided by surface area per chart must match.
        let mut uv_area = vec![0.0f64; result.report.charts];
        let mut area = vec![0.0f64; result.report.charts];
        for (tri, wedges) in result.mesh.tris.iter().enumerate() {
            let chart = result.tri_chart[tri] as usize;
            let [a, b, c] = wedges.map(|w| result.mesh.wedge_uv[w as usize]);
            uv_area[chart] += f64::from(math::uv_area(a, b, c).abs());
            let [p, q, r] = result.mesh.tri_positions(tri);
            area[chart] += f64::from(math::tri_area(p, q, r));
        }
        let density: Vec<f64> = uv_area.iter().zip(&area).map(|(u, a)| u / a).collect();
        let (min, max) = density.iter().fold((f64::INFINITY, 0.0f64), |(lo, hi), d| {
            (lo.min(*d), hi.max(*d))
        });
        assert!(max / min < 1.01, "density varies: {min} .. {max}");
        assert!(result.report.occupancy > 0.3, "{:?}", result.report);
    }

    #[test]
    fn generation_can_be_cancelled() {
        let mesh = shapes::sphere(24, 32, 0.0);
        let result = generate(&mesh, &[], &UvSettings::default(), &mut |f, _| f < 0.5);
        assert!(matches!(result, Err(UvError::Cancelled)));
    }
}
