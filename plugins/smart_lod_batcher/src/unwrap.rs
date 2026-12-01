//! Flattening one chart: planar projection, least-squares conformal maps (LSCM,
//! Lévy et al. 2002) and the measures that decide whether a result is usable.
//!
//! UVs in here are "v up" with front faces counter-clockwise; the flip to the host's
//! top-left origin happens once, when the final UV map is written.

use crate::charts::Chart;
use crate::math::{self, V3};
use crate::mesh::WorkMesh;

pub type Uv = [f64; 2];

fn point(mesh: &WorkMesh, chart: &Chart, vertex: u32) -> V3 {
    mesh.points[chart.vert_point[vertex as usize] as usize]
}

/// Area-weighted mean normal of the chart; zero for a closed surface.
pub fn mean_normal(mesh: &WorkMesh, chart: &Chart) -> V3 {
    let mut sum = [0.0f32; 3];
    for tri in &chart.local_tris {
        let [a, b, c] = tri.map(|v| point(mesh, chart, v));
        sum = math::add(sum, math::tri_normal(a, b, c));
    }
    math::normalize(sum)
}

/// Two unit vectors that span the plane perpendicular to `axis`, so that
/// `(tangent, bitangent, axis)` is right-handed.
pub fn plane_basis(axis: V3) -> (V3, V3) {
    let helper = if axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let tangent = math::normalize(math::cross(helper, axis));
    let tangent = if math::length(tangent) > 0.0 {
        tangent
    } else {
        [1.0, 0.0, 0.0]
    };
    (tangent, math::cross(axis, tangent))
}

/// Orthographic projection along `axis`. Free of flips if every triangle faces `axis`.
pub fn project(mesh: &WorkMesh, chart: &Chart, axis: V3) -> Vec<Uv> {
    let (tangent, bitangent) = plane_basis(axis);
    (0..chart.vert_point.len() as u32)
        .map(|v| {
            let p = point(mesh, chart, v);
            [
                f64::from(math::dot(p, tangent)),
                f64::from(math::dot(p, bitangent)),
            ]
        })
        .collect()
}

/// Per triangle: the complex coefficients of the conformality condition, already
/// divided by sqrt(2·area), as (real, imaginary) for the three corners.
struct Conformal {
    re: [f64; 3],
    im: [f64; 3],
}

fn conformal_rows(mesh: &WorkMesh, chart: &Chart) -> Vec<Conformal> {
    chart
        .local_tris
        .iter()
        .map(|tri| {
            let [p0, p1, p2] = tri.map(|v| point(mesh, chart, v).map(f64::from));
            let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
            let a = (e1[0] * e1[0] + e1[1] * e1[1] + e1[2] * e1[2]).sqrt();
            if a <= 0.0 {
                return Conformal {
                    re: [0.0; 3],
                    im: [0.0; 3],
                };
            }
            // Triangle in its own plane: q0 = (0,0), q1 = (a,0), q2 = (b,c).
            let b = (e2[0] * e1[0] + e2[1] * e1[1] + e2[2] * e1[2]) / a;
            let c = ((e2[0] * e2[0] + e2[1] * e2[1] + e2[2] * e2[2]) - b * b)
                .max(0.0)
                .sqrt();
            let scale = (a * c).sqrt();
            if scale <= 0.0 {
                return Conformal {
                    re: [0.0; 3],
                    im: [0.0; 3],
                };
            }
            Conformal {
                re: [(b - a) / scale, -b / scale, a / scale],
                im: [c / scale, -c / scale, 0.0],
            }
        })
        .collect()
}

/// Least-squares conformal map of the chart, solved with preconditioned CGLS starting
/// from `start`. Two far-apart vertices stay pinned at their start position, which
/// fixes position, rotation and scale. `keep_going` is asked every few iterations and
/// may cancel (→ `None`).
pub fn lscm(
    mesh: &WorkMesh,
    chart: &Chart,
    start: Vec<Uv>,
    max_iterations: usize,
    keep_going: &mut dyn FnMut() -> bool,
) -> Option<Vec<Uv>> {
    let vertex_count = chart.vert_point.len();
    if vertex_count < 3 {
        return Some(start);
    }
    let rows = conformal_rows(mesh, chart);

    // Pins: the vertex farthest from the first one, then the one farthest from that.
    let farthest = |from: usize| -> usize {
        let origin = start[from];
        (0..vertex_count)
            .max_by(|&a, &b| {
                let da = (start[a][0] - origin[0]).powi(2) + (start[a][1] - origin[1]).powi(2);
                let db = (start[b][0] - origin[0]).powi(2) + (start[b][1] - origin[1]).powi(2);
                da.total_cmp(&db)
            })
            .unwrap_or(from)
    };
    let pin_a = farthest(0);
    let pin_b = farthest(pin_a);
    if pin_a == pin_b {
        return Some(start);
    }

    let mut x = start;
    let free = |v: usize| v != pin_a && v != pin_b;

    // Jacobi preconditioner: squared column norms (equal for u and v of a vertex).
    let mut diagonal = vec![0.0f64; vertex_count];
    for (row, tri) in rows.iter().zip(&chart.local_tris) {
        for j in 0..3 {
            diagonal[tri[j] as usize] += row.re[j] * row.re[j] + row.im[j] * row.im[j];
        }
    }

    let apply = |x: &[Uv], out: &mut [Uv]| {
        for ((row, tri), out) in rows.iter().zip(&chart.local_tris).zip(out.iter_mut()) {
            let (mut re, mut im) = (0.0, 0.0);
            for j in 0..3 {
                let [u, v] = x[tri[j] as usize];
                re += row.re[j] * u - row.im[j] * v;
                im += row.im[j] * u + row.re[j] * v;
            }
            *out = [re, im];
        }
    };
    let apply_transposed = |r: &[Uv], out: &mut [Uv]| {
        out.iter_mut().for_each(|o| *o = [0.0, 0.0]);
        for ((row, tri), [re, im]) in rows.iter().zip(&chart.local_tris).zip(r) {
            for j in 0..3 {
                let o = &mut out[tri[j] as usize];
                o[0] += row.re[j] * re + row.im[j] * im;
                o[1] += -row.im[j] * re + row.re[j] * im;
            }
        }
    };

    // Minimize |A x|² over the free vertices; the pinned ones act as the right-hand side.
    let mut residual = vec![[0.0; 2]; rows.len()];
    apply(&x, &mut residual);
    residual.iter_mut().for_each(|r| *r = [-r[0], -r[1]]);
    let mut s = vec![[0.0; 2]; vertex_count];
    let mut z = vec![[0.0; 2]; vertex_count];
    let mut p = vec![[0.0; 2]; vertex_count];
    let mut q = vec![[0.0; 2]; rows.len()];

    let precondition = |s: &mut [Uv], z: &mut [Uv]| -> f64 {
        let mut gamma = 0.0;
        for v in 0..vertex_count {
            if !free(v) || diagonal[v] <= 0.0 {
                s[v] = [0.0, 0.0];
                z[v] = [0.0, 0.0];
                continue;
            }
            z[v] = [s[v][0] / diagonal[v], s[v][1] / diagonal[v]];
            gamma += s[v][0] * z[v][0] + s[v][1] * z[v][1];
        }
        gamma
    };

    apply_transposed(&residual, &mut s);
    let mut gamma = precondition(&mut s, &mut z);
    let gamma_start = gamma;
    p.copy_from_slice(&z);
    for iteration in 0..max_iterations {
        if gamma <= gamma_start * 1e-12 || gamma <= 0.0 {
            break;
        }
        if iteration % 16 == 0 && !keep_going() {
            return None;
        }
        apply(&p, &mut q);
        let qq: f64 = q.iter().map(|r| r[0] * r[0] + r[1] * r[1]).sum();
        if qq <= 0.0 {
            break;
        }
        let alpha = gamma / qq;
        for v in 0..vertex_count {
            x[v][0] += alpha * p[v][0];
            x[v][1] += alpha * p[v][1];
        }
        for (r, q) in residual.iter_mut().zip(&q) {
            r[0] -= alpha * q[0];
            r[1] -= alpha * q[1];
        }
        apply_transposed(&residual, &mut s);
        let gamma_next = precondition(&mut s, &mut z);
        let beta = gamma_next / gamma;
        gamma = gamma_next;
        for v in 0..vertex_count {
            p[v][0] = z[v][0] + beta * p[v][0];
            p[v][1] = z[v][1] + beta * p[v][1];
        }
    }
    Some(x)
}

/// How good a flattening is. Distortion values are 1 for a perfect map.
#[derive(Clone, Copy, Debug, Default)]
pub struct Quality {
    /// Triangles that are mirrored in UV space.
    pub flipped: usize,
    /// Triangles without UV area although they have surface area.
    pub collapsed: usize,
    /// Ratio of the larger to the smaller stretch direction (angle distortion).
    pub angle_mean: f64,
    pub angle_max: f64,
    /// Deviation of the local texel density from the chart mean, as a factor ≥ 1.
    pub area_mean: f64,
    pub area_max: f64,
    pub area_3d: f64,
    pub area_uv: f64,
    /// Share of the covered UV area that is covered more than once.
    pub overlap: f64,
}

impl Quality {
    pub fn usable(&self, max_distortion: f64) -> bool {
        self.flipped == 0
            && self.overlap < 0.002
            && self.angle_mean <= max_distortion
            && self.area_mean <= max_distortion
    }
}

pub fn quality(mesh: &WorkMesh, chart: &Chart, uv: &[Uv]) -> Quality {
    let mut result = Quality::default();
    let mut per_tri: Vec<(f64, f64, f64)> = Vec::with_capacity(chart.local_tris.len());
    for tri in &chart.local_tris {
        let [p0, p1, p2] = tri.map(|v| point(mesh, chart, v));
        let area_3d = f64::from(math::tri_area(p0, p1, p2));
        let [a, b, c] = tri.map(|v| uv[v as usize]);
        let area_uv = 0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]));
        if area_3d <= 0.0 {
            continue;
        }
        if area_uv < 0.0 {
            result.flipped += 1;
        } else if area_uv == 0.0 {
            result.collapsed += 1;
        }
        // Jacobian of the map from the triangle's own plane to UV space.
        let e1 = math::sub(p1, p0);
        let e2 = math::sub(p2, p0);
        let len = f64::from(math::length(e1));
        let x2 = f64::from(math::dot(e2, e1)) / len.max(f64::MIN_POSITIVE);
        let y2 = (f64::from(math::dot(e2, e2)) - x2 * x2).max(0.0).sqrt();
        let (du1, dv1) = (b[0] - a[0], b[1] - a[1]);
        let (du2, dv2) = (c[0] - a[0], c[1] - a[1]);
        let mut angle = f64::INFINITY;
        if len > 0.0 && y2 > 0.0 {
            let j00 = du1 / len;
            let j10 = dv1 / len;
            let j01 = (du2 - j00 * x2) / y2;
            let j11 = (dv2 - j10 * x2) / y2;
            let sum = j00 * j00 + j01 * j01 + j10 * j10 + j11 * j11;
            let det = (j00 * j11 - j01 * j10).abs();
            let root = (sum * sum - 4.0 * det * det).max(0.0).sqrt();
            let (major, minor) = (
                ((sum + root) * 0.5).sqrt(),
                ((sum - root) * 0.5).max(0.0).sqrt(),
            );
            if minor > 0.0 {
                angle = major / minor;
            }
        }
        result.area_3d += area_3d;
        result.area_uv += area_uv.abs();
        per_tri.push((area_3d, area_uv.abs(), angle));
    }
    // Infinite ratios (degenerate UV triangles) are capped so one sliver cannot hide
    // the state of the rest; flips and collapses are counted separately.
    const CAP: f64 = 100.0;
    if result.area_3d <= 0.0 {
        // Nothing but degenerate triangles: there is no surface to distort.
        result.angle_mean = 1.0;
        result.area_mean = 1.0;
        return result;
    }
    if result.area_uv <= 0.0 {
        result.angle_mean = CAP;
        result.area_mean = CAP;
        result.angle_max = CAP;
        result.area_max = CAP;
        return result;
    }
    let density = result.area_uv / result.area_3d;
    for (area_3d, area_uv, angle) in per_tri {
        let weight = area_3d / result.area_3d;
        let angle = angle.min(CAP);
        let ratio = area_uv / area_3d / density;
        let area = if ratio > 0.0 {
            ratio.max(1.0 / ratio).min(CAP)
        } else {
            CAP
        };
        result.angle_mean += weight * angle;
        result.area_mean += weight * area;
        result.angle_max = result.angle_max.max(angle);
        result.area_max = result.area_max.max(area);
    }
    result.overlap = overlap(chart, uv);
    result
}

/// Rasterizes the chart into a coarse grid and reports the share of covered cells that
/// more than one triangle claims. Cells are sampled at their center, so triangles that
/// merely share an edge never count twice.
fn overlap(chart: &Chart, uv: &[Uv]) -> f64 {
    const RESOLUTION: usize = 512;
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for p in uv {
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    let extent = (max[0] - min[0]).max(max[1] - min[1]);
    if extent <= 0.0 || !extent.is_finite() {
        return 0.0;
    }
    let cell = extent / RESOLUTION as f64;
    let mut grid = vec![0u8; RESOLUTION * RESOLUTION];
    for tri in &chart.local_tris {
        let [a, b, c] = tri.map(|v| {
            let p = uv[v as usize];
            [(p[0] - min[0]) / cell, (p[1] - min[1]) / cell]
        });
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
        if area == 0.0 {
            continue;
        }
        let lo = |k: usize| (a[k].min(b[k]).min(c[k]) - 0.5).ceil().max(0.0) as usize;
        let hi = |k: usize| {
            ((a[k].max(b[k]).max(c[k]) - 0.5).floor() as isize).min(RESOLUTION as isize - 1)
        };
        let (x0, y0, x1, y1) = (lo(0), lo(1), hi(0), hi(1));
        let edge = |p: [f64; 2], q: [f64; 2], x: f64, y: f64| {
            (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])
        };
        let sign = area.signum();
        for y in y0 as isize..=y1 {
            for x in x0 as isize..=x1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let inside = edge(a, b, px, py) * sign > 0.0
                    && edge(b, c, px, py) * sign > 0.0
                    && edge(c, a, px, py) * sign > 0.0;
                if inside {
                    let slot = &mut grid[y as usize * RESOLUTION + x as usize];
                    *slot = slot.saturating_add(1);
                }
            }
        }
    }
    let covered = grid.iter().filter(|&&c| c > 0).count();
    let twice = grid.iter().filter(|&&c| c > 1).count();
    if covered == 0 {
        0.0
    } else {
        twice as f64 / covered as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charts::{build_chart, user_charts, Topology};
    use crate::mesh::shapes;

    fn single_chart(mesh: &WorkMesh) -> Chart {
        let mut topology = Topology::new(mesh, &[]);
        let mut labels = Vec::new();
        let charts = user_charts(mesh, &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 1);
        let mut scratch = vec![0; mesh.tris.len()];
        build_chart(mesh, &topology, &labels, charts[0].clone(), &mut scratch)
    }

    #[test]
    fn projection_of_a_flat_grid_is_isometric() {
        let mesh = shapes::grid(8, |_, _| 0.0, false);
        let chart = single_chart(&mesh);
        let uv = project(&mesh, &chart, mean_normal(&mesh, &chart));
        let q = quality(&mesh, &chart, &uv);
        assert_eq!(q.flipped, 0);
        assert!((q.area_uv - 1.0).abs() < 1e-6);
        assert!(q.angle_max < 1.0001 && q.area_max < 1.0001, "{q:?}");
        assert_eq!(q.overlap, 0.0);
    }

    #[test]
    fn lscm_removes_the_shear_of_a_projection() {
        // A tilted roof: projecting along the mean normal squashes both slopes.
        let mesh = shapes::grid(16, |u, _| (u - 0.5).abs() * 1.5, false);
        let chart = single_chart(&mesh);
        let start = project(&mesh, &chart, mean_normal(&mesh, &chart));
        let before = quality(&mesh, &chart, &start);
        let uv = lscm(&mesh, &chart, start, 2000, &mut || true).unwrap();
        let after = quality(&mesh, &chart, &uv);
        assert_eq!(after.flipped, 0);
        assert!(before.angle_mean > 1.5, "{before:?}");
        // A roof is developable: the conformal map is an isometry up to scale.
        assert!(after.angle_max < 1.01, "{after:?}");
        assert!(after.area_max < 1.01, "{after:?}");
    }

    #[test]
    fn mirrored_and_folded_maps_are_reported() {
        let mesh = shapes::grid(8, |_, _| 0.0, false);
        let chart = single_chart(&mesh);
        let good = project(&mesh, &chart, mean_normal(&mesh, &chart));
        let mirrored: Vec<Uv> = good.iter().map(|p| [-p[0], p[1]]).collect();
        assert_eq!(
            quality(&mesh, &chart, &mirrored).flipped,
            chart.local_tris.len()
        );
        // Fold the sheet in the middle: one half lands on the other.
        let mid = good.iter().map(|p| p[0]).sum::<f64>() / good.len() as f64;
        let folded: Vec<Uv> = good
            .iter()
            .map(|p| [mid - (p[0] - mid).abs(), p[1]])
            .collect();
        let q = quality(&mesh, &chart, &folded);
        assert!(q.flipped > 0);
        assert!(q.overlap > 0.9, "{q:?}");
        assert!(!q.usable(4.0));
    }

    #[test]
    fn cancelling_stops_the_solver() {
        let mesh = shapes::grid(16, |u, _| (u - 0.5).abs(), false);
        let chart = single_chart(&mesh);
        let start = project(&mesh, &chart, mean_normal(&mesh, &chart));
        assert!(lscm(&mesh, &chart, start, 100, &mut || false).is_none());
    }
}
