//! Measures what a simplification did to the things it must preserve: UV islands, seam
//! and border lines, material boundaries, UV validity and the surface itself.
//! Everything is computed from the two meshes alone, independent of the simplifier.

use std::collections::HashMap;

use meshinspector_plugin::tr;

use crate::bvh::Bvh;
use crate::math::{self, V2, V3};
use crate::mesh::{WorkMesh, BORDER, MATERIAL, NONMANIFOLD, SEAM};

/// A family of feature lines before and after.
#[derive(Clone, Copy, Debug, Default)]
pub struct LineStats {
    pub length_before: f32,
    pub length_after: f32,
    /// Distance from the original line to the simplified line.
    pub deviation_max: f32,
    pub deviation_mean: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UvState {
    pub islands: usize,
    /// Triangles mirrored against the host convention.
    pub flipped: usize,
    /// Triangles with surface but without UV area.
    pub degenerate: usize,
    pub out_of_range: usize,
    pub non_finite: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Validation {
    pub triangles_before: usize,
    pub triangles_after: usize,
    pub uv_before: UvState,
    pub uv_after: UvState,
    pub seams: LineStats,
    pub borders: LineStats,
    pub materials: LineStats,
    /// Largest distance of an original island border to the new one, in UV units.
    pub uv_border_deviation: f32,
    pub degenerate_triangles: usize,
    pub open_edges_before: usize,
    pub open_edges_after: usize,
    pub nonmanifold_before: usize,
    pub nonmanifold_after: usize,
    pub materials_before: usize,
    pub materials_after: usize,
    /// Largest relative change of the surface area of one material.
    pub material_area_change: f32,
    /// Distance from sampled original vertices to the simplified surface.
    pub surface_deviation_max: f32,
    pub surface_deviation_rms: f32,
}

impl LineStats {
    fn merge(&mut self, other: &Self) {
        // The mean is weighted by line length, which is what it was sampled along.
        let total = self.length_before + other.length_before;
        if total > 0.0 {
            self.deviation_mean = (self.deviation_mean * self.length_before
                + other.deviation_mean * other.length_before)
                / total;
        }
        self.length_before = total;
        self.length_after += other.length_after;
        self.deviation_max = self.deviation_max.max(other.deviation_max);
    }
}

impl UvState {
    fn merge(&mut self, other: &Self) {
        self.islands += other.islands;
        self.flipped += other.flipped;
        self.degenerate += other.degenerate;
        self.out_of_range += other.out_of_range;
        self.non_finite += other.non_finite;
    }
}

impl Validation {
    /// Combines the results of several meshes of one scene: counts and lengths add up,
    /// deviations take the worst case.
    pub fn merge(&mut self, other: &Self) {
        self.triangles_before += other.triangles_before;
        self.triangles_after += other.triangles_after;
        self.uv_before.merge(&other.uv_before);
        self.uv_after.merge(&other.uv_after);
        self.seams.merge(&other.seams);
        self.borders.merge(&other.borders);
        self.materials.merge(&other.materials);
        self.uv_border_deviation = self.uv_border_deviation.max(other.uv_border_deviation);
        self.degenerate_triangles += other.degenerate_triangles;
        self.open_edges_before += other.open_edges_before;
        self.open_edges_after += other.open_edges_after;
        self.nonmanifold_before += other.nonmanifold_before;
        self.nonmanifold_after += other.nonmanifold_after;
        self.materials_before += other.materials_before;
        self.materials_after += other.materials_after;
        self.material_area_change = self.material_area_change.max(other.material_area_change);
        self.surface_deviation_max = self.surface_deviation_max.max(other.surface_deviation_max);
        self.surface_deviation_rms = self.surface_deviation_rms.max(other.surface_deviation_rms);
    }

    /// Findings that make the result unfit for export, as messages for the user.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.uv_after.non_finite > 0 {
            out.push(format!(
                "{} {}",
                self.uv_after.non_finite,
                tr("invalid UV values", "ungültige UV-Werte")
            ));
        }
        if self.uv_after.islands != self.uv_before.islands {
            out.push(format!(
                "{}: {} {} {}",
                tr("UV islands", "UV-Inseln"),
                self.uv_after.islands,
                tr("instead of", "statt"),
                self.uv_before.islands
            ));
        }
        if self.uv_after.flipped > self.uv_before.flipped {
            out.push(format!(
                "{} {}",
                self.uv_after.flipped - self.uv_before.flipped,
                tr("flipped UV triangles", "gespiegelte UV-Dreiecke")
            ));
        }
        if self.materials_after < self.materials_before {
            out.push(format!(
                "{}: {} {} {}",
                tr("Materials", "Materialien"),
                self.materials_after,
                tr("instead of", "statt"),
                self.materials_before
            ));
        }
        if self.open_edges_before == 0 && self.open_edges_after > 0 {
            out.push(format!(
                "{} {}",
                self.open_edges_after,
                tr("new open edges", "neue offene Kanten")
            ));
        }
        if self.nonmanifold_after > self.nonmanifold_before {
            out.push(format!(
                "{} {}",
                self.nonmanifold_after - self.nonmanifold_before,
                tr("new non-manifold edges", "neue nicht-mannigfaltige Kanten")
            ));
        }
        if self.degenerate_triangles > 0 {
            out.push(format!(
                "{} {}",
                self.degenerate_triangles,
                tr("degenerate triangles", "degenerierte Dreiecke")
            ));
        }
        out
    }
}

struct Lines {
    /// 3D segments per kind bit: border, seam, material.
    segments: [Vec<[V3; 2]>; 3],
    /// UV segments of island borders (one per adjacent triangle).
    uv_segments: Vec<[V2; 2]>,
    open_edges: usize,
    nonmanifold: usize,
}

const KINDS: [u8; 3] = [BORDER, SEAM, MATERIAL];

fn lines(mesh: &WorkMesh) -> Lines {
    let sorted = mesh.sorted_half_edges();
    let mut out = Lines {
        segments: [Vec::new(), Vec::new(), Vec::new()],
        uv_segments: Vec::new(),
        open_edges: 0,
        nonmanifold: 0,
    };
    WorkMesh::for_each_edge(&sorted, |a, b, corners| {
        let kind = mesh.edge_kind(corners, true);
        if kind == 0 {
            return;
        }
        let segment = [mesh.points[a as usize], mesh.points[b as usize]];
        for (slot, bit) in KINDS.iter().enumerate() {
            if kind & bit != 0 {
                out.segments[slot].push(segment);
            }
        }
        out.open_edges += usize::from(kind & BORDER != 0);
        out.nonmanifold += usize::from(kind & NONMANIFOLD != 0);
        if mesh.has_uv && kind & (BORDER | SEAM) != 0 {
            for (_, corner) in corners {
                let tri = (*corner / 3) as usize;
                let i = (*corner % 3) as usize;
                out.uv_segments.push([
                    mesh.wedge_uv[mesh.tris[tri][i] as usize],
                    mesh.wedge_uv[mesh.tris[tri][(i + 1) % 3] as usize],
                ]);
            }
        }
    });
    out
}

fn length(segments: &[[V3; 2]]) -> f32 {
    segments
        .iter()
        .map(|s| f64::from(math::distance(s[0], s[1])))
        .sum::<f64>() as f32
}

fn line_stats(before: &[[V3; 2]], after: &[[V3; 2]]) -> LineStats {
    let mut stats = LineStats {
        length_before: length(before),
        length_after: length(after),
        ..LineStats::default()
    };
    if before.is_empty() {
        return stats;
    }
    if after.is_empty() {
        stats.deviation_max = f32::INFINITY;
        stats.deviation_mean = f32::INFINITY;
        return stats;
    }
    let bvh = Bvh::build(after.len(), |i| math::bounds(&after[i]));
    let mut sum = 0.0f64;
    let mut samples = 0usize;
    for segment in before {
        for p in [
            segment[0],
            math::lerp(segment[0], segment[1], 0.5),
            segment[1],
        ] {
            let nearest = bvh.nearest(p, |i| {
                let s = after[i as usize];
                math::distance(p, math::closest_on_segment(p, s[0], s[1]))
            });
            if let Some((_, d)) = nearest {
                stats.deviation_max = stats.deviation_max.max(d);
                sum += f64::from(d);
                samples += 1;
            }
        }
    }
    stats.deviation_mean = (sum / samples.max(1) as f64) as f32;
    stats
}

fn uv_border_deviation(before: &[[V2; 2]], after: &[[V2; 2]]) -> f32 {
    if before.is_empty() || after.is_empty() {
        return 0.0;
    }
    let lift = |p: V2| [p[0], p[1], 0.0];
    let bvh = Bvh::build(after.len(), |i| {
        math::bounds(&[lift(after[i][0]), lift(after[i][1])])
    });
    let mut worst = 0.0f32;
    for segment in before {
        for p in segment {
            if let Some((_, d)) = bvh.nearest(lift(*p), |i| {
                let s = after[i as usize];
                math::distance_to_segment_2d(*p, s[0], s[1])
            }) {
                worst = worst.max(d);
            }
        }
    }
    worst
}

pub fn uv_state(mesh: &WorkMesh) -> UvState {
    let mut state = UvState::default();
    if !mesh.has_uv {
        return state;
    }
    // Islands: wedges connected through triangles.
    let mut parent: Vec<u32> = (0..mesh.wedge_point.len() as u32).collect();
    fn find(parent: &mut [u32], mut w: u32) -> u32 {
        while parent[w as usize] != w {
            parent[w as usize] = parent[parent[w as usize] as usize];
            w = parent[w as usize];
        }
        w
    }
    let mut used = vec![false; mesh.wedge_point.len()];
    for (tri, wedges) in mesh.tris.iter().enumerate() {
        // A triangle with a repeated point is not part of any surface or island.
        let points = mesh.tri_points(tri);
        if points[0] == points[1] || points[1] == points[2] || points[2] == points[0] {
            continue;
        }
        let [a, b, c] = wedges.map(|w| mesh.wedge_uv[w as usize]);
        if [a, b, c].iter().flatten().any(|v| !v.is_finite()) {
            state.non_finite += 1;
            continue;
        }
        if [a, b, c]
            .iter()
            .flatten()
            .any(|v| !(-1e-4..=1.0 + 1e-4).contains(v))
        {
            state.out_of_range += 1;
        }
        let [p, q, r] = mesh.tri_positions(tri);
        if math::tri_area(p, q, r) > 0.0 {
            let area = math::uv_area(a, b, c);
            // Host convention: UV origin top-left, front faces have negative area.
            if area > 0.0 {
                state.flipped += 1;
            } else if area == 0.0 {
                state.degenerate += 1;
            }
        }
        for w in wedges {
            used[*w as usize] = true;
        }
        let root = find(&mut parent, wedges[0]);
        for w in &wedges[1..] {
            let other = find(&mut parent, *w);
            parent[other as usize] = root;
        }
    }
    state.islands = (0..mesh.wedge_point.len() as u32)
        .filter(|&w| used[w as usize] && find(&mut parent, w) == w)
        .count();
    state
}

fn material_areas(mesh: &WorkMesh) -> HashMap<u32, f64> {
    let mut areas: HashMap<u32, f64> = HashMap::new();
    for tri in 0..mesh.tris.len() {
        let [a, b, c] = mesh.tri_positions(tri);
        *areas.entry(mesh.tri_material[tri]).or_default() += f64::from(math::tri_area(a, b, c));
    }
    areas
}

/// Compares the mesh before simplification with the result.
pub fn compare(before: &WorkMesh, after: &WorkMesh) -> Validation {
    let lines_before = lines(before);
    let lines_after = lines(after);
    let mut result = Validation {
        triangles_before: before.tris.len(),
        triangles_after: after.tris.len(),
        uv_before: uv_state(before),
        uv_after: uv_state(after),
        borders: line_stats(&lines_before.segments[0], &lines_after.segments[0]),
        seams: line_stats(&lines_before.segments[1], &lines_after.segments[1]),
        materials: line_stats(&lines_before.segments[2], &lines_after.segments[2]),
        uv_border_deviation: uv_border_deviation(
            &lines_before.uv_segments,
            &lines_after.uv_segments,
        ),
        open_edges_before: lines_before.open_edges,
        open_edges_after: lines_after.open_edges,
        nonmanifold_before: lines_before.nonmanifold,
        nonmanifold_after: lines_after.nonmanifold,
        ..Validation::default()
    };

    let areas_before = material_areas(before);
    let areas_after = material_areas(after);
    result.materials_before = areas_before.len();
    result.materials_after = areas_after.len();
    for (material, area) in &areas_before {
        let now = areas_after.get(material).copied().unwrap_or(0.0);
        if *area > 0.0 {
            result.material_area_change = result
                .material_area_change
                .max(((now - area) / area).abs() as f32);
        }
    }

    result.degenerate_triangles = (0..after.tris.len())
        .filter(|&t| {
            let [a, b, c] = after.tri_positions(t);
            math::tri_area(a, b, c) <= 0.0
        })
        .count();

    (result.surface_deviation_max, result.surface_deviation_rms) = surface_deviation(before, after);
    result
}

/// Distance from the points of `before` (sampled) to the surface of `after`: the
/// largest one and the root mean square.
pub fn surface_deviation(before: &WorkMesh, after: &WorkMesh) -> (f32, f32) {
    if after.tris.is_empty() {
        return (0.0, 0.0);
    }
    let bvh = Bvh::build(after.tris.len(), |t| math::bounds(&after.tri_positions(t)));
    let stride = (before.points.len() / 20_000).max(1);
    let mut worst = 0.0f32;
    let mut sum = 0.0f64;
    let mut samples = 0usize;
    for p in before.points.iter().step_by(stride) {
        let nearest = bvh.nearest(*p, |t| {
            let [a, b, c] = after.tri_positions(t as usize);
            math::distance(*p, math::closest_on_triangle(*p, a, b, c))
        });
        if let Some((_, d)) = nearest {
            worst = worst.max(d);
            sum += f64::from(d) * f64::from(d);
            samples += 1;
        }
    }
    (worst, (sum / samples.max(1) as f64).sqrt() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;
    use crate::simplify::{simplify, SeamMode, Settings};
    use crate::uvgen::{generate, UvSettings};

    fn unlimited() -> Settings {
        Settings {
            max_error: f32::INFINITY,
            ..Settings::default()
        }
    }

    #[test]
    fn identical_meshes_show_no_change() {
        let mesh = shapes::seamed_grid(8, true);
        let v = compare(&mesh, &mesh);
        assert_eq!(v.uv_before.islands, 2);
        assert_eq!(v.uv_after.islands, 2);
        assert_eq!(v.seams.deviation_max, 0.0);
        assert_eq!(v.borders.deviation_max, 0.0);
        assert_eq!(v.materials_before, 2);
        assert_eq!(v.surface_deviation_max, 0.0);
        assert!((v.seams.length_before - 1.0).abs() < 1e-5);
        // The test grid has v-up UVs, i.e. mirrored for the host; no new flips though.
        assert!(v.problems().is_empty(), "{:?}", v.problems());
    }

    #[test]
    fn a_lost_island_is_a_problem() {
        let before = shapes::seamed_grid(4, false);
        let mut after = before.clone();
        // Drop the second half: one island and one seam line are gone.
        let half = after.tris.len() / 2;
        after.tris.truncate(half);
        after.tri_material.truncate(half);
        let v = compare(&before, &after);
        assert_eq!(v.uv_after.islands, 1);
        assert!(v.problems().iter().any(|p| p.contains("UV islands")));
        assert!(v.seams.deviation_max.is_infinite());
    }

    /// The acceptance test of the pipeline: a closed, bumpy surface gets UVs, is reduced
    /// to 5 %, and every island border is still where it was.
    #[test]
    fn uv_islands_and_their_borders_survive_simplification() {
        let source = shapes::sphere(64, 96, 0.04);
        let uv = generate(&source, &[], &UvSettings::default(), &mut |_, _| true).unwrap();
        let target = source.tris.len() / 20;
        for mode in [SeamMode::AlongSeam, SeamMode::Locked] {
            // With locked seams and no error limit the interior of every island would
            // collapse onto its border; the limit is what keeps the shape there.
            let settings = Settings {
                seam_mode: mode,
                max_error: if mode == SeamMode::Locked {
                    0.01
                } else {
                    f32::INFINITY
                },
                ..Settings::default()
            };
            let lod = simplify(&uv.mesh, &settings, &[target], &mut |_| true)
                .unwrap()
                .remove(0);
            let v = compare(&uv.mesh, &lod.mesh);
            assert!(v.problems().is_empty(), "{mode:?}: {:?}", v.problems());
            assert_eq!(v.uv_after.islands, uv.report.charts);
            assert_eq!(v.uv_after.flipped, 0);
            assert_eq!(v.uv_after.out_of_range, 0);
            assert_eq!(v.open_edges_after, 0);
            let diagonal = math::diagonal(&source.points);
            match mode {
                SeamMode::Locked => {
                    assert!(v.seams.deviation_max < 1e-6);
                    assert!(v.uv_border_deviation < 1e-6);
                    assert!((v.seams.length_after - v.seams.length_before).abs() < 1e-3);
                }
                SeamMode::AlongSeam => {
                    assert!(lod.mesh.tris.len() <= target, "{}", lod.mesh.tris.len());
                    assert!(
                        v.seams.deviation_max < 0.03 * diagonal,
                        "seam moved {} of {diagonal}",
                        v.seams.deviation_max
                    );
                    // Island borders may cut corners, but stay within the padding scale.
                    assert!(v.uv_border_deviation < 0.02, "{}", v.uv_border_deviation);
                }
            }
            assert!(
                v.surface_deviation_max < 0.05 * diagonal,
                "{mode:?}: surface moved {}",
                v.surface_deviation_max
            );
        }
    }

    #[test]
    fn material_boundary_stays_in_place() {
        let mesh = shapes::seamed_grid(24, true);
        let lod = simplify(&mesh, &unlimited(), &[60], &mut |_| true)
            .unwrap()
            .remove(0);
        let v = compare(&mesh, &lod.mesh);
        assert_eq!(v.materials_after, 2);
        assert!(v.materials.deviation_max < 1e-3, "{:?}", v.materials);
        assert!(v.material_area_change < 0.01, "{}", v.material_area_change);
        // The border undulates slightly in height; it may straighten a little.
        assert!(v.borders.deviation_max < 0.01, "{:?}", v.borders);
    }
}

#[cfg(test)]
mod degenerate_input {
    use super::*;
    use crate::mesh::shapes;
    use crate::simplify::{simplify, Settings};
    use crate::uvgen::{generate, UvSettings};

    /// Sculpt exports contain triangles with a repeated point. They must neither count
    /// as UV islands nor make the reduction look like it lost islands.
    #[test]
    fn collapsed_source_triangles_are_not_islands() {
        let mut source = shapes::sphere(32, 48, 0.02);
        let w = source.tris[10][0];
        for _ in 0..5 {
            source.tris.push([w, w, source.tris[20][1]]);
            source.tri_material.push(0);
        }
        let settings = UvSettings {
            auto_complete: true,
            ..UvSettings::default()
        };
        let uv = generate(&source, &[], &settings, &mut |_, _| true).unwrap();
        assert_eq!(uv_state(&uv.mesh).islands, uv.report.charts);
        let lod = simplify(
            &uv.mesh,
            &Settings {
                max_error: f32::INFINITY,
                ..Settings::default()
            },
            &[300],
            &mut |_| true,
        )
        .unwrap()
        .remove(0);
        let v = compare(&uv.mesh, &lod.mesh);
        assert!(v.problems().is_empty(), "{:?}", v.problems());
        assert_eq!(v.uv_after.islands, uv.report.charts);
    }
}

#[cfg(test)]
mod border_tolerance {
    use super::*;
    use crate::mesh::shapes;
    use crate::simplify::{simplify, Settings};
    use crate::uvgen::{generate, UvSettings};

    /// Island borders may slide, but only as far in UV space as the tolerance allows —
    /// otherwise an island would grow into the padding of its neighbor.
    #[test]
    fn island_borders_stay_within_the_uv_tolerance() {
        let source = shapes::sphere(64, 96, 0.04);
        let uv_settings = UvSettings {
            auto_complete: true,
            ..UvSettings::default()
        };
        let uv = generate(&source, &[], &uv_settings, &mut |_, _| true).unwrap();
        let target = source.tris.len() / 20;
        let run = |tolerance: f32| {
            let settings = Settings {
                max_error: f32::INFINITY,
                uv_border_tolerance: tolerance,
                ..Settings::default()
            };
            let lod = simplify(&uv.mesh, &settings, &[target], &mut |_| true)
                .unwrap()
                .remove(0);
            (compare(&uv.mesh, &lod.mesh), lod.mesh.tris.len())
        };
        let (free, _) = run(f32::INFINITY);
        let tolerance = free.uv_border_deviation * 0.2;
        assert!(tolerance > 0.0, "the unconstrained run must move borders");
        let (bound, triangles) = run(tolerance);
        assert!(bound.problems().is_empty(), "{:?}", bound.problems());
        assert!(
            bound.uv_border_deviation <= tolerance * 1.001,
            "{} > {tolerance}",
            bound.uv_border_deviation
        );
        // The price is a few more triangles along the seams, not a failed reduction.
        assert!(triangles < target * 2, "{triangles} for target {target}");
    }
}
