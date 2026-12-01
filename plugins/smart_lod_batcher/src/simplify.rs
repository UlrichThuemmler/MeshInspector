//! UV-aware triangle simplification with quadric error metrics.
//!
//! Half-edge collapses only: a point is merged into one of its neighbors, never moved to
//! a new position. Every surviving vertex therefore keeps its original position, UV and
//! chart, so the UV map of the result is a subset of the input UV map — nothing is
//! re-unwrapped or interpolated.
//!
//! What may collapse where follows from the *feature lines* of the input (open borders,
//! UV seams, hard edges, optionally material boundaries):
//! - a point off all lines may collapse into any neighbor,
//! - a point on exactly one line may only slide along that line,
//! - line ends, crossings and non-manifold points never move.
//!
//! That keeps every line as a (coarser) polyline and every UV island as an island.
//! The cost of a collapse is the classic plane quadric of the point plus edge quadrics
//! along the lines plus Hoppe-style attribute quadrics for the UVs, as in meshoptimizer.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use crate::math::{self, V2, V3};
use crate::mesh::{WorkMesh, BORDER, CREASE, MATERIAL, NONE, NONMANIFOLD, SEAM};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeamMode {
    /// Seam vertices never move ("hard preserve").
    Locked,
    /// Seam vertices may slide along their seam ("soft preserve").
    AlongSeam,
}

#[derive(Clone, Debug)]
pub struct Settings {
    /// Largest accepted collapse error as a fraction of the bounding-box diagonal.
    pub max_error: f32,
    /// Weight of UV distortion against geometric error; 0 ignores UVs in the cost.
    pub uv_weight: f32,
    /// 0..1: how little a face normal may turn in one collapse (0 = only flips rejected).
    pub normal_preservation: f32,
    /// 0..1: keeps strongly curved regions (ridges, contours) longer.
    pub silhouette: f32,
    pub seam_mode: SeamMode,
    /// 0..1: weight of the seam edge quadrics.
    pub seam_weight: f32,
    /// 0..1: weight of the open-border edge quadrics.
    pub boundary_weight: f32,
    /// Treat material boundaries as feature lines.
    pub protect_materials: bool,
    /// How far an island border may move in UV space (UV units) through collapses
    /// along seams and open borders. Keeps islands inside their padding.
    pub uv_border_tolerance: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_error: 0.01,
            uv_weight: 1.0,
            normal_preservation: 0.3,
            silhouette: 0.3,
            seam_mode: SeamMode::AlongSeam,
            seam_weight: 0.5,
            boundary_weight: 1.0,
            protect_materials: true,
            uv_border_tolerance: f32::INFINITY,
        }
    }
}

/// One simplified level.
pub struct Lod {
    pub mesh: WorkMesh,
    /// Largest collapse error applied so far, in the units of the input positions.
    pub error: f32,
    /// The target was not reached: the error limit or the feature lines stopped it.
    pub stopped_early: bool,
}

#[derive(Clone, Copy, Default)]
struct Quadric {
    a00: f64,
    a11: f64,
    a22: f64,
    a10: f64,
    a20: f64,
    a21: f64,
    b0: f64,
    b1: f64,
    b2: f64,
    c: f64,
    w: f64,
}

impl Quadric {
    fn from_plane(n: [f64; 3], d: f64, w: f64) -> Self {
        Self {
            a00: n[0] * n[0] * w,
            a11: n[1] * n[1] * w,
            a22: n[2] * n[2] * w,
            a10: n[0] * n[1] * w,
            a20: n[0] * n[2] * w,
            a21: n[1] * n[2] * w,
            b0: n[0] * d * w,
            b1: n[1] * d * w,
            b2: n[2] * d * w,
            c: d * d * w,
            w,
        }
    }

    fn add(&mut self, o: &Self) {
        self.a00 += o.a00;
        self.a11 += o.a11;
        self.a22 += o.a22;
        self.a10 += o.a10;
        self.a20 += o.a20;
        self.a21 += o.a21;
        self.b0 += o.b0;
        self.b1 += o.b1;
        self.b2 += o.b2;
        self.c += o.c;
        self.w += o.w;
    }

    fn value(&self, p: [f64; 3]) -> f64 {
        let [x, y, z] = p;
        self.a00 * x * x
            + self.a11 * y * y
            + self.a22 * z * z
            + 2.0 * (self.a10 * x * y + self.a20 * x * z + self.a21 * y * z)
            + 2.0 * (self.b0 * x + self.b1 * y + self.b2 * z)
            + self.c
    }

    /// Weighted mean squared distance to the accumulated planes.
    fn error(&self, p: [f64; 3]) -> f64 {
        if self.w > 0.0 {
            self.value(p).abs() / self.w
        } else {
            0.0
        }
    }
}

/// Attribute quadric for the two UV components (Hoppe 1999, in the form meshoptimizer
/// uses): the squared difference between the UV a vertex has and the UV the original
/// triangles would interpolate at its position.
#[derive(Clone, Copy, Default)]
struct UvQuadric {
    q: Quadric,
    g: [[f64; 4]; 2],
}

impl UvQuadric {
    fn add(&mut self, o: &Self) {
        self.q.add(&o.q);
        for k in 0..2 {
            for i in 0..4 {
                self.g[k][i] += o.g[k][i];
            }
        }
    }

    fn error(&self, p: [f64; 3], uv: [f64; 2]) -> f64 {
        if self.q.w <= 0.0 {
            return 0.0;
        }
        let mut r = self.q.value(p);
        for k in 0..2 {
            let g = self.g[k];
            let predicted = g[0] * p[0] + g[1] * p[1] + g[2] * p[2] + g[3];
            r += uv[k] * uv[k] * self.q.w - 2.0 * uv[k] * predicted;
        }
        r.abs() / self.q.w
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// A collapse waiting in the queue: point `a` into point `b`.
struct Entry {
    priority: f64,
    error: f64,
    a: u32,
    b: u32,
    version: u32,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Entry {}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    /// Reversed, so the binary max-heap yields the cheapest collapse first.
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .priority
            .total_cmp(&self.priority)
            .then(other.a.cmp(&self.a))
    }
}

/// How the wedges of the removed point map onto wedges of the target point.
#[derive(Clone, Copy)]
struct Candidate {
    b: u32,
    error: f64,
    pairs: [(u32, u32); 4],
    pair_count: usize,
    shared: usize,
}

impl Candidate {
    fn target_wedge(&self, wedge: u32) -> Option<u32> {
        self.pairs[..self.pair_count]
            .iter()
            .find(|(from, _)| *from == wedge)
            .map(|(_, to)| *to)
    }
}

struct Simplifier<'a> {
    mesh: &'a WorkMesh,
    settings: &'a Settings,
    /// Point positions, centered and scaled so the bounding-box diagonal is 1.
    pos: Vec<[f64; 3]>,
    /// Per wedge, scaled by the UV weight.
    uv: Vec<[f64; 2]>,
    corner_wedge: Vec<u32>,
    /// Linked list of the corners at each point.
    corner_next: Vec<u32>,
    point_head: Vec<u32>,
    tri_alive: Vec<bool>,
    tri_count: usize,
    /// Kind of the feature line a point lies on; 0 = free.
    line_kind: Vec<u8>,
    locked: Vec<bool>,
    /// Priority multiplier from local curvature (silhouette preservation).
    curvature: Vec<f32>,
    point_quadric: Vec<Quadric>,
    wedge_quadric: Vec<UvQuadric>,
    version: Vec<u32>,
    mark: Vec<u32>,
    stamp: u32,
    heap: BinaryHeap<Entry>,
    cos_limit: f64,
    max_applied: f64,
    diagonal: f64,
    /// Per wedge on an island border: how far the border has moved there in UV space,
    /// summed over the collapses that ended in this wedge.
    uv_drift: Vec<f32>,
}

impl<'a> Simplifier<'a> {
    fn new(mesh: &'a WorkMesh, settings: &'a Settings) -> Self {
        let (min, max) = math::bounds(&mesh.points);
        let diagonal = f64::from(math::distance(min, max)).max(f64::MIN_POSITIVE);
        let center = math::lerp(min, max, 0.5);
        let pos: Vec<[f64; 3]> = mesh
            .points
            .iter()
            .map(|p| [0, 1, 2].map(|k| (f64::from(p[k]) - f64::from(center[k])) / diagonal))
            .collect();
        let uv_scale = f64::from(settings.uv_weight.max(0.0));
        let uv = mesh
            .wedge_uv
            .iter()
            .map(|uv| [f64::from(uv[0]) * uv_scale, f64::from(uv[1]) * uv_scale])
            .collect();

        let corner_count = mesh.tris.len() * 3;
        let mut this = Self {
            mesh,
            settings,
            pos,
            uv,
            corner_wedge: mesh.tris.iter().flatten().copied().collect(),
            corner_next: vec![NONE; corner_count],
            point_head: vec![NONE; mesh.points.len()],
            tri_alive: vec![true; mesh.tris.len()],
            tri_count: 0,
            line_kind: vec![0; mesh.points.len()],
            locked: vec![false; mesh.points.len()],
            curvature: vec![0.0; mesh.points.len()],
            point_quadric: vec![Quadric::default(); mesh.points.len()],
            wedge_quadric: Vec::new(),
            version: vec![0; mesh.points.len()],
            mark: vec![0; mesh.points.len()],
            stamp: 0,
            heap: BinaryHeap::new(),
            // 0 → 90° (only flips are rejected), 1 → 30°.
            cos_limit: (std::f64::consts::FRAC_PI_2
                - f64::from(settings.normal_preservation.clamp(0.0, 1.0))
                    * std::f64::consts::FRAC_PI_3)
                .cos()
                .max(0.0),
            max_applied: 0.0,
            diagonal,
            uv_drift: if mesh.has_uv {
                vec![0.0; mesh.wedge_point.len()]
            } else {
                Vec::new()
            },
        };
        this.link_corners();
        this.classify_points();
        this.build_quadrics();
        this
    }

    fn point_of_corner(&self, corner: usize) -> u32 {
        self.mesh.wedge_point[self.corner_wedge[corner] as usize]
    }

    fn link_corners(&mut self) {
        for tri in 0..self.mesh.tris.len() {
            let p = self.mesh.tri_points(tri);
            // Degenerate input triangles carry no surface; they are dropped up front.
            if p[0] == p[1] || p[1] == p[2] || p[2] == p[0] {
                self.tri_alive[tri] = false;
                continue;
            }
            self.tri_count += 1;
            for (i, point) in p.iter().enumerate() {
                let corner = tri * 3 + i;
                self.corner_next[corner] = self.point_head[*point as usize];
                self.point_head[*point as usize] = corner as u32;
            }
        }
    }

    /// Finds the feature lines and what each point may do, and adds the edge quadrics
    /// that hold the lines in place.
    fn classify_points(&mut self) {
        let mesh = self.mesh;
        let sorted = mesh.sorted_half_edges();
        let mut degree = vec![0u8; mesh.points.len()];
        let mut mixed = vec![false; mesh.points.len()];
        let mut edge_quadrics: Vec<(u32, u32, Quadric)> = Vec::new();
        let border_weight = 10.0 * f64::from(self.settings.boundary_weight.clamp(0.0, 1.0));
        let seam_weight = 10.0 * f64::from(self.settings.seam_weight.clamp(0.0, 1.0));

        WorkMesh::for_each_edge(&sorted, |a, b, corners| {
            let kind = mesh.edge_kind(corners, self.settings.protect_materials);
            if kind == 0 {
                return;
            }
            for point in [a, b] {
                let p = point as usize;
                if degree[p] == 0 {
                    self.line_kind[p] = kind;
                } else if self.line_kind[p] != kind {
                    mixed[p] = true;
                }
                degree[p] = degree[p].saturating_add(1);
            }
            let weight = if kind & BORDER != 0 {
                border_weight
            } else if kind & SEAM != 0 {
                seam_weight
            } else if kind & MATERIAL != 0 {
                5.0
            } else {
                1.0
            };
            if weight <= 0.0 {
                return;
            }
            // One plane per adjacent triangle, through the edge and perpendicular to
            // the triangle: moving the line sideways costs, sliding along it does not.
            for (_, corner) in corners.iter().take(2) {
                let tri = (*corner / 3) as usize;
                let i = (*corner % 3) as usize;
                let points = mesh.tri_points(tri);
                let p0 = self.pos[points[i] as usize];
                let p1 = self.pos[points[(i + 1) % 3] as usize];
                let p2 = self.pos[points[(i + 2) % 3] as usize];
                let edge = sub(p1, p0);
                let length = dot(edge, edge).sqrt();
                if length <= 0.0 {
                    continue;
                }
                let dir = edge.map(|c| c / length);
                let to_third = sub(p2, p0);
                let along = dot(to_third, dir);
                let mut normal = [0, 1, 2].map(|k| to_third[k] - dir[k] * along);
                let normal_length = dot(normal, normal).sqrt();
                if normal_length <= 0.0 {
                    continue;
                }
                normal = normal.map(|c| c / normal_length);
                let quadric = Quadric::from_plane(normal, -dot(normal, p0), length * weight);
                edge_quadrics.push((a, b, quadric));
            }
        });

        for (a, b, quadric) in edge_quadrics {
            self.point_quadric[a as usize].add(&quadric);
            self.point_quadric[b as usize].add(&quadric);
        }
        for p in 0..mesh.points.len() {
            let kind = self.line_kind[p];
            let on_one_line = degree[p] == 2 && !mixed[p] && kind & NONMANIFOLD == 0;
            if degree[p] != 0 && !on_one_line {
                self.locked[p] = true;
            }
            if kind & SEAM != 0 && self.settings.seam_mode == SeamMode::Locked {
                self.locked[p] = true;
            }
        }
    }

    fn build_quadrics(&mut self) {
        let mesh = self.mesh;
        let use_uv = mesh.has_uv && self.settings.uv_weight > 0.0;
        if use_uv {
            self.wedge_quadric = vec![UvQuadric::default(); mesh.wedge_point.len()];
        }
        let mut normal_sum = vec![[0.0f64; 3]; mesh.points.len()];
        let mut area_sum = vec![0.0f64; mesh.points.len()];

        for tri in 0..mesh.tris.len() {
            if !self.tri_alive[tri] {
                continue;
            }
            let points = mesh.tri_points(tri);
            let [p0, p1, p2] = points.map(|p| self.pos[p as usize]);
            let (e1, e2) = (sub(p1, p0), sub(p2, p0));
            let mut normal = cross(e1, e2);
            let area = dot(normal, normal).sqrt();
            if area <= 0.0 {
                continue;
            }
            for point in points {
                for k in 0..3 {
                    normal_sum[point as usize][k] += normal[k];
                }
                area_sum[point as usize] += area;
            }
            normal = normal.map(|c| c / area);
            // sqrt(area) makes the error scale linearly with size (as meshoptimizer).
            let weight = area.sqrt();
            let plane = Quadric::from_plane(normal, -dot(normal, p0), weight);
            for point in points {
                self.point_quadric[point as usize].add(&plane);
            }

            if use_uv {
                let wedges = mesh.tris[tri];
                let (d00, d01, d11) = (dot(e1, e1), dot(e1, e2), dot(e2, e2));
                let denom = d00 * d11 - d01 * d01;
                if denom <= 0.0 {
                    continue;
                }
                // Gradients of the barycentric coordinates of p1 and p2.
                let g1 = [0, 1, 2].map(|k| (d11 * e1[k] - d01 * e2[k]) / denom);
                let g2 = [0, 1, 2].map(|k| (d00 * e2[k] - d01 * e1[k]) / denom);
                let mut quadric = UvQuadric::default();
                quadric.q.w = weight;
                for k in 0..2 {
                    let [s0, s1, s2] = wedges.map(|w| self.uv[w as usize][k]);
                    let g = [0, 1, 2].map(|i| g1[i] * (s1 - s0) + g2[i] * (s2 - s0));
                    let offset = s0 - dot(g, p0);
                    quadric.q.a00 += weight * g[0] * g[0];
                    quadric.q.a11 += weight * g[1] * g[1];
                    quadric.q.a22 += weight * g[2] * g[2];
                    quadric.q.a10 += weight * g[0] * g[1];
                    quadric.q.a20 += weight * g[0] * g[2];
                    quadric.q.a21 += weight * g[1] * g[2];
                    quadric.q.b0 += weight * g[0] * offset;
                    quadric.q.b1 += weight * g[1] * offset;
                    quadric.q.b2 += weight * g[2] * offset;
                    quadric.q.c += weight * offset * offset;
                    quadric.g[k] = [weight * g[0], weight * g[1], weight * g[2], weight * offset];
                }
                for wedge in wedges {
                    self.wedge_quadric[wedge as usize].add(&quadric);
                }
            }
        }

        // 0 on flat regions, towards 1 where the surrounding normals fan out.
        for p in 0..mesh.points.len() {
            if area_sum[p] > 0.0 {
                let spread = 1.0 - dot(normal_sum[p], normal_sum[p]).sqrt() / area_sum[p];
                self.curvature[p] = spread.clamp(0.0, 1.0) as f32;
            }
        }
    }

    /// Live corners at `point`; unlinks corners of dead triangles on the way.
    fn fan(&mut self, point: u32, out: &mut Vec<u32>) {
        out.clear();
        let mut previous = NONE;
        let mut corner = self.point_head[point as usize];
        while corner != NONE {
            let next = self.corner_next[corner as usize];
            if self.tri_alive[(corner / 3) as usize] {
                out.push(corner);
                previous = corner;
            } else if previous == NONE {
                self.point_head[point as usize] = next;
            } else {
                self.corner_next[previous as usize] = next;
            }
            corner = next;
        }
    }

    /// The other two corners of the triangle, in winding order after `corner`.
    fn others(corner: u32) -> (usize, usize) {
        let tri = (corner / 3) as usize * 3;
        let i = (corner % 3) as usize;
        (tri + (i + 1) % 3, tri + (i + 2) % 3)
    }

    /// Checks the line rules and the wedge mapping for collapsing `a` into `b` and
    /// computes the error. `fan_a` are the live corners at `a`.
    fn candidate(&self, a: u32, b: u32, fan_a: &[u32]) -> Option<Candidate> {
        let mesh = self.mesh;
        let mut shared = [(0u32, 0u32, 0u32); 2];
        let mut shared_count = 0;
        for &corner in fan_a {
            let (c1, c2) = Self::others(corner);
            let at_b = if self.point_of_corner(c1) == b {
                c1
            } else if self.point_of_corner(c2) == b {
                c2
            } else {
                continue;
            };
            if shared_count == 2 {
                return None;
            }
            shared[shared_count] = (
                self.corner_wedge[corner as usize],
                self.corner_wedge[at_b],
                corner / 3,
            );
            shared_count += 1;
        }

        let kind = match shared_count {
            1 => BORDER,
            2 => {
                let ((a0, b0, t0), (a1, b1, t1)) = (shared[0], shared[1]);
                let mut kind = 0;
                if a0 != a1 || b0 != b1 {
                    let uv = &mesh.wedge_uv;
                    let uv_differs = mesh.has_uv
                        && (uv[a0 as usize] != uv[a1 as usize]
                            || uv[b0 as usize] != uv[b1 as usize]);
                    kind |= if uv_differs { SEAM } else { CREASE };
                }
                if self.settings.protect_materials
                    && mesh.tri_material[t0 as usize] != mesh.tri_material[t1 as usize]
                {
                    kind |= MATERIAL;
                }
                kind
            }
            _ => return None,
        };
        // A point on a line only slides along that line; a free point has no line edges.
        if kind != self.line_kind[a as usize] {
            return None;
        }

        let mut candidate = Candidate {
            b,
            error: 0.0,
            pairs: [(0, 0); 4],
            pair_count: 0,
            shared: shared_count,
        };
        for &(from, to, _) in &shared[..shared_count] {
            match candidate.target_wedge(from) {
                Some(existing) if existing != to => return None,
                Some(_) => {}
                None => {
                    candidate.pairs[candidate.pair_count] = (from, to);
                    candidate.pair_count += 1;
                }
            }
        }
        // Every wedge at `a` needs a wedge of the same surface side at `b`; otherwise
        // the collapse would drag triangles across a seam or hard edge.
        for &corner in fan_a {
            candidate.target_wedge(self.corner_wedge[corner as usize])?;
        }

        let target = self.pos[b as usize];
        let mut error = self.point_quadric[a as usize].error(target);
        if !self.wedge_quadric.is_empty() {
            for &(from, to) in &candidate.pairs[..candidate.pair_count] {
                error += self.wedge_quadric[from as usize].error(target, self.uv[to as usize]);
            }
        }
        candidate.error = error;
        Some(candidate)
    }

    /// Kind of the edge between `p` and `q`, from the live corners at `p`.
    fn edge_kind(&self, p_fan: &[u32], q: u32) -> u8 {
        let mesh = self.mesh;
        let mut sides = [(0u32, 0u32, 0u32); 2];
        let mut count = 0;
        for &corner in p_fan {
            let (c1, c2) = Self::others(corner);
            let at_q = if self.point_of_corner(c1) == q {
                c1
            } else if self.point_of_corner(c2) == q {
                c2
            } else {
                continue;
            };
            if count == 2 {
                return NONMANIFOLD;
            }
            sides[count] = (
                self.corner_wedge[corner as usize],
                self.corner_wedge[at_q],
                corner / 3,
            );
            count += 1;
        }
        match count {
            0 => 0,
            1 => BORDER,
            _ => {
                let ((p0, q0, t0), (p1, q1, t1)) = (sides[0], sides[1]);
                let mut kind = 0;
                if p0 != p1 || q0 != q1 {
                    let uv = &mesh.wedge_uv;
                    let uv_differs = mesh.has_uv
                        && (uv[p0 as usize] != uv[p1 as usize]
                            || uv[q0 as usize] != uv[q1 as usize]);
                    kind |= if uv_differs { SEAM } else { CREASE };
                }
                if self.settings.protect_materials
                    && mesh.tri_material[t0 as usize] != mesh.tri_material[t1 as usize]
                {
                    kind |= MATERIAL;
                }
                kind
            }
        }
    }

    /// What collapsing `a` along its line does to the island borders in UV space: the
    /// border wedges whose accumulated drift grows, with the new value. `None` if a
    /// border would move further than the tolerance.
    ///
    /// The border runs `c – a – b` and becomes `c – b`. Everything that was merged into
    /// `a` or `c` before lies within their drift of the old segments; the new segment
    /// is at most `moved` (distance of `a` from it) further away.
    fn border_drift(
        &self,
        a: u32,
        candidate: &Candidate,
        fan_a: &[u32],
    ) -> Option<([(u32, f32); 8], usize)> {
        let mesh = self.mesh;
        let mut out = ([(0u32, 0.0f32); 8], 0usize);
        if self.uv_drift.is_empty() || self.line_kind[a as usize] & (SEAM | BORDER) == 0 {
            return Some(out);
        }
        let b = candidate.b;
        for &corner in fan_a {
            let (c1, c2) = Self::others(corner);
            for at_c in [c1, c2] {
                let c = self.point_of_corner(at_c);
                if c == b || self.edge_kind(fan_a, c) == 0 {
                    continue;
                }
                let from = self.corner_wedge[corner as usize];
                let at_c = self.corner_wedge[at_c];
                let Some(to) = candidate.target_wedge(from) else {
                    continue;
                };
                let uv = |w: u32| mesh.wedge_uv[w as usize];
                let moved = math::distance_to_segment_2d(uv(from), uv(at_c), uv(to));
                let total = self.uv_drift[from as usize].max(self.uv_drift[at_c as usize]) + moved;
                if total > self.settings.uv_border_tolerance {
                    return None;
                }
                for wedge in [to, at_c] {
                    if out.1 < out.0.len() {
                        out.0[out.1] = (wedge, total);
                        out.1 += 1;
                    }
                }
            }
        }
        Some(out)
    }

    /// Topology and orientation checks for an otherwise acceptable collapse.
    fn valid(&mut self, a: u32, candidate: &Candidate, fan_a: &[u32], fan_b: &[u32]) -> bool {
        let b = candidate.b;
        // Link condition: `a` and `b` may share exactly the points opposite their
        // common edge, otherwise the collapse would pinch the surface.
        self.stamp += 2;
        let stamp = self.stamp;
        for &corner in fan_a {
            let (c1, c2) = Self::others(corner);
            for other in [c1, c2] {
                let point = self.point_of_corner(other);
                self.mark[point as usize] = stamp;
            }
        }
        let mut common = 0;
        for &corner in fan_b {
            let (c1, c2) = Self::others(corner);
            for other in [c1, c2] {
                let point = self.point_of_corner(other);
                if point != a && self.mark[point as usize] == stamp {
                    self.mark[point as usize] = stamp + 1;
                    common += 1;
                }
            }
        }
        if common != candidate.shared {
            return false;
        }

        // A triangle enclosed by feature lines on all sides is the last piece of an
        // island (or of a hole's rim); sliding along its edge would erase it.
        if self.line_kind[a as usize] != 0 {
            for &corner in fan_a {
                let (c1, c2) = Self::others(corner);
                let (q1, q2) = (self.point_of_corner(c1), self.point_of_corner(c2));
                let opposite = if q1 == b {
                    q2
                } else if q2 == b {
                    q1
                } else {
                    continue;
                };
                if self.edge_kind(fan_a, opposite) != 0 && self.edge_kind(fan_b, opposite) != 0 {
                    return false;
                }
            }
        }

        if self.border_drift(a, candidate, fan_a).is_none() {
            return false;
        }

        let mesh = self.mesh;
        let (from, to) = (self.pos[a as usize], self.pos[b as usize]);
        for &corner in fan_a {
            let (c1, c2) = Self::others(corner);
            let (q1, q2) = (self.point_of_corner(c1), self.point_of_corner(c2));
            if q1 == b || q2 == b {
                continue;
            }
            let (p1, p2) = (self.pos[q1 as usize], self.pos[q2 as usize]);
            let before = cross(sub(p1, from), sub(p2, from));
            let after = cross(sub(p1, to), sub(p2, to));
            let (before_len, after_len) = (dot(before, before).sqrt(), dot(after, after).sqrt());
            if after_len <= 1e-30 {
                return false;
            }
            if before_len > 0.0 && dot(before, after) <= self.cos_limit * before_len * after_len {
                return false;
            }
            if mesh.has_uv {
                let wedge = self.corner_wedge[corner as usize];
                // `candidate` covered every wedge of the fan, so the lookup succeeds.
                let Some(target) = candidate.target_wedge(wedge) else {
                    return false;
                };
                let uv = |w: u32| mesh.wedge_uv[w as usize];
                let (u1, u2) = (uv(self.corner_wedge[c1]), uv(self.corner_wedge[c2]));
                let before = math::uv_area(uv(wedge), u1, u2);
                let after = math::uv_area(uv(target), u1, u2);
                if before * after < 0.0 || (before != 0.0 && after == 0.0) {
                    return false;
                }
            }
        }
        true
    }

    /// Cheapest valid collapse of `a`, if any.
    fn best(&mut self, a: u32, scratch: &mut Scratch) -> Option<Entry> {
        if self.locked[a as usize] {
            return None;
        }
        let mut fan_a = std::mem::take(&mut scratch.fan_a);
        let mut fan_b = std::mem::take(&mut scratch.fan_b);
        self.fan(a, &mut fan_a);

        self.stamp += 2;
        let stamp = self.stamp;
        scratch.candidates.clear();
        for &corner in &fan_a {
            let (c1, c2) = Self::others(corner);
            for other in [c1, c2] {
                let b = self.point_of_corner(other);
                if self.mark[b as usize] != stamp {
                    self.mark[b as usize] = stamp;
                    if let Some(candidate) = self.candidate(a, b, &fan_a) {
                        scratch.candidates.push(candidate);
                    }
                }
            }
        }
        scratch
            .candidates
            .sort_unstable_by(|x, y| x.error.total_cmp(&y.error));

        let mut result = None;
        for i in 0..scratch.candidates.len() {
            let candidate = scratch.candidates[i];
            self.fan(candidate.b, &mut fan_b);
            if self.valid(a, &candidate, &fan_a, &fan_b) {
                let keep = 1.0
                    + 8.0
                        * f64::from(self.settings.silhouette.clamp(0.0, 1.0))
                        * f64::from(self.curvature[a as usize]);
                result = Some(Entry {
                    priority: candidate.error * keep,
                    error: candidate.error,
                    a,
                    b: candidate.b,
                    version: self.version[a as usize],
                });
                break;
            }
        }
        scratch.fan_a = fan_a;
        scratch.fan_b = fan_b;
        result
    }

    fn push_best(&mut self, point: u32, scratch: &mut Scratch) {
        if let Some(entry) = self.best(point, scratch) {
            self.heap.push(entry);
        }
    }

    /// Collapses `a` into `b` if that is still valid. Returns false if it was not.
    fn collapse(&mut self, a: u32, b: u32, scratch: &mut Scratch) -> bool {
        let mut fan_a = std::mem::take(&mut scratch.fan_a);
        let mut fan_b = std::mem::take(&mut scratch.fan_b);
        self.fan(a, &mut fan_a);
        self.fan(b, &mut fan_b);
        let candidate = self
            .candidate(a, b, &fan_a)
            .filter(|candidate| self.valid(a, candidate, &fan_a, &fan_b));
        let done = if let Some(candidate) = candidate {
            if let Some((drift, count)) = self.border_drift(a, &candidate, &fan_a) {
                for &(wedge, total) in &drift[..count] {
                    let slot = &mut self.uv_drift[wedge as usize];
                    *slot = slot.max(total);
                }
            }
            // What was merged into `a` earlier now belongs to the wedges it maps to.
            if !self.uv_drift.is_empty() {
                for &(from, to) in &candidate.pairs[..candidate.pair_count] {
                    let inherited = self.uv_drift[from as usize];
                    let slot = &mut self.uv_drift[to as usize];
                    *slot = slot.max(inherited);
                }
            }
            for &corner in &fan_a {
                let (c1, c2) = Self::others(corner);
                if self.point_of_corner(c1) == b || self.point_of_corner(c2) == b {
                    self.tri_alive[(corner / 3) as usize] = false;
                    self.tri_count -= 1;
                    continue;
                }
                let wedge = self.corner_wedge[corner as usize];
                if let Some(target) = candidate.target_wedge(wedge) {
                    self.corner_wedge[corner as usize] = target;
                }
                self.corner_next[corner as usize] = self.point_head[b as usize];
                self.point_head[b as usize] = corner;
            }
            self.point_head[a as usize] = NONE;
            let removed = self.point_quadric[a as usize];
            self.point_quadric[b as usize].add(&removed);
            if !self.wedge_quadric.is_empty() {
                for &(from, to) in &candidate.pairs[..candidate.pair_count] {
                    let removed = self.wedge_quadric[from as usize];
                    self.wedge_quadric[to as usize].add(&removed);
                }
            }
            self.max_applied = self.max_applied.max(candidate.error);
            true
        } else {
            false
        };
        scratch.fan_a = fan_a;
        scratch.fan_b = fan_b;
        done
    }

    /// Re-evaluates `b` and every point around it after a collapse into `b`.
    fn refresh_around(&mut self, b: u32, scratch: &mut Scratch) {
        let mut ring = std::mem::take(&mut scratch.ring);
        let mut fan = std::mem::take(&mut scratch.fan_b);
        self.fan(b, &mut fan);
        self.stamp += 2;
        let stamp = self.stamp;
        ring.clear();
        ring.push(b);
        self.mark[b as usize] = stamp;
        for &corner in &fan {
            let (c1, c2) = Self::others(corner);
            for other in [c1, c2] {
                let point = self.point_of_corner(other);
                if self.mark[point as usize] != stamp {
                    self.mark[point as usize] = stamp;
                    ring.push(point);
                }
            }
        }
        scratch.fan_b = fan;
        for &point in &ring {
            self.version[point as usize] += 1;
            self.push_best(point, scratch);
        }
        scratch.ring = ring;
    }

    /// The current state as a compact mesh with recomputed normals.
    fn extract(&self) -> WorkMesh {
        let mesh = self.mesh;
        let mut out = WorkMesh {
            name: mesh.name.clone(),
            has_uv: mesh.has_uv,
            ..WorkMesh::default()
        };
        let mut point_map = vec![NONE; mesh.points.len()];
        let mut wedge_map = vec![NONE; mesh.wedge_point.len()];
        for tri in 0..mesh.tris.len() {
            if !self.tri_alive[tri] {
                continue;
            }
            let mut wedges = [0u32; 3];
            for (i, slot) in wedges.iter_mut().enumerate() {
                let wedge = self.corner_wedge[tri * 3 + i] as usize;
                if wedge_map[wedge] == NONE {
                    let point = mesh.wedge_point[wedge] as usize;
                    if point_map[point] == NONE {
                        point_map[point] = out.points.len() as u32;
                        out.points.push(mesh.points[point]);
                    }
                    wedge_map[wedge] = out.wedge_point.len() as u32;
                    out.wedge_point.push(point_map[point]);
                    out.wedge_normal.push(mesh.wedge_normal[wedge]);
                    out.wedge_uv.push(mesh.wedge_uv[wedge]);
                }
                *slot = wedge_map[wedge];
            }
            out.tris.push(wedges);
            out.tri_material.push(mesh.tri_material[tri]);
        }
        recompute_normals(&mut out);
        out
    }
}

#[derive(Default)]
struct Scratch {
    fan_a: Vec<u32>,
    fan_b: Vec<u32>,
    ring: Vec<u32>,
    candidates: Vec<Candidate>,
}

/// Replaces the wedge normals by angle-weighted face normals of the simplified surface.
/// Wedges of one point that shared a source normal stay smooth with each other (a UV
/// seam does not become a shading seam); wedges with different source normals keep
/// their hard edge.
pub fn recompute_normals(mesh: &mut WorkMesh) {
    let mut groups: HashMap<(u32, [u32; 3]), u32> = HashMap::new();
    let wedge_group: Vec<u32> = (0..mesh.wedge_point.len())
        .map(|w| {
            let key = (
                mesh.wedge_point[w],
                mesh.wedge_normal[w].map(|c| (c + 0.0).to_bits()),
            );
            let next = groups.len() as u32;
            *groups.entry(key).or_insert(next)
        })
        .collect();
    let mut sums: Vec<V3> = vec![[0.0; 3]; groups.len()];
    for tri in 0..mesh.tris.len() {
        let p = mesh.tri_positions(tri);
        let normal = math::normalize(math::tri_normal(p[0], p[1], p[2]));
        for i in 0..3 {
            let e1 = math::normalize(math::sub(p[(i + 1) % 3], p[i]));
            let e2 = math::normalize(math::sub(p[(i + 2) % 3], p[i]));
            let angle = math::dot(e1, e2).clamp(-1.0, 1.0).acos();
            let group = wedge_group[mesh.tris[tri][i] as usize] as usize;
            sums[group] = math::add(sums[group], math::scale(normal, angle));
        }
    }
    for (w, normal) in mesh.wedge_normal.iter_mut().enumerate() {
        let sum = sums[wedge_group[w] as usize];
        if math::length(sum) > 0.0 {
            *normal = math::normalize(sum);
        }
    }
}

/// Simplifies `mesh` to each of `targets` (triangle counts, any order) and returns one
/// level per target, largest first. Each further level may use twice the error of the
/// one before. `progress` receives 0..=1 and returns false to cancel (→ `None`).
pub fn simplify(
    mesh: &WorkMesh,
    settings: &Settings,
    targets: &[usize],
    progress: &mut dyn FnMut(f32) -> bool,
) -> Option<Vec<Lod>> {
    let mut targets = targets.to_vec();
    targets.sort_unstable_by(|a, b| b.cmp(a));
    let mut this = Simplifier::new(mesh, settings);
    let mut scratch = Scratch::default();
    let start = this.tri_count;
    let last_target = targets.last().copied().unwrap_or(start).min(start);
    let span = (start - last_target).max(1) as f32;

    if !progress(0.0) {
        return None;
    }
    for point in 0..mesh.points.len() as u32 {
        if point.is_multiple_of(65536) && !progress(0.0) {
            return None;
        }
        this.push_best(point, &mut scratch);
    }

    let mut lods = Vec::with_capacity(targets.len());
    let mut deferred: Vec<Entry> = Vec::new();
    let mut steps = 0u32;
    for (level, &target) in targets.iter().enumerate() {
        let limit = f64::from(settings.max_error.max(0.0)) * f64::powi(2.0, level as i32);
        let limit = limit * limit;
        this.heap.extend(deferred.drain(..));
        while this.tri_count > target {
            let Some(entry) = this.heap.pop() else {
                break;
            };
            if entry.version != this.version[entry.a as usize] {
                continue;
            }
            if entry.error > limit {
                deferred.push(entry);
                continue;
            }
            if this.collapse(entry.a, entry.b, &mut scratch) {
                this.refresh_around(entry.b, &mut scratch);
            } else {
                // The neighborhood of the target changed since this was queued.
                this.version[entry.a as usize] += 1;
                this.push_best(entry.a, &mut scratch);
            }
            steps += 1;
            if steps.is_multiple_of(1024) && !progress((start - this.tri_count) as f32 / span) {
                return None;
            }
        }
        lods.push(Lod {
            mesh: this.extract(),
            error: (this.max_applied.sqrt() * this.diagonal) as f32,
            stopped_early: this.tri_count > target,
        });
    }
    progress(1.0);
    Some(lods)
}

/// Wedge UVs as plain arrays, for tests that compare before and after.
pub fn uv_set(mesh: &WorkMesh) -> std::collections::HashSet<[u32; 2]> {
    let key = |uv: V2| uv.map(|c| (c + 0.0).to_bits());
    mesh.tris
        .iter()
        .flatten()
        .map(|&w| key(mesh.wedge_uv[w as usize]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;

    fn run(mesh: &WorkMesh, settings: &Settings, target: usize) -> Lod {
        simplify(mesh, settings, &[target], &mut |_| true)
            .expect("not cancelled")
            .remove(0)
    }

    fn unlimited() -> Settings {
        Settings {
            max_error: f32::INFINITY,
            ..Settings::default()
        }
    }

    #[test]
    fn flat_grid_reduces_to_few_triangles_without_error() {
        let mesh = shapes::grid(32, |_, _| 0.0, true);
        let lod = run(&mesh, &unlimited(), 2);
        // The four corners are locked, the border may slide: two triangles remain.
        assert_eq!(lod.mesh.tris.len(), 2);
        assert!(lod.error < 1e-5, "error {}", lod.error);
        let area = lod.mesh.surface_area();
        assert!((area - 1.0).abs() < 1e-5, "area {area}");
    }

    #[test]
    fn result_uvs_are_a_subset_of_the_input_uvs() {
        let mesh = shapes::grid(24, |u, v| (u * 9.0).sin() * (v * 7.0).cos() * 0.05, true);
        let lod = run(&mesh, &unlimited(), 200);
        assert!(lod.mesh.tris.len() <= 200);
        let before = uv_set(&mesh);
        assert!(uv_set(&lod.mesh).is_subset(&before));
        // The grid UVs are the XZ position; that relation must survive untouched.
        for (w, uv) in lod.mesh.wedge_uv.iter().enumerate() {
            let p = lod.mesh.points[lod.mesh.wedge_point[w] as usize];
            assert_eq!([p[0], p[2]], *uv);
        }
    }

    #[test]
    fn seam_and_border_lines_survive_as_lines() {
        let mesh = shapes::seamed_grid(16, true);
        let lod = run(&mesh, &unlimited(), 40);
        let features = lod.mesh.feature_edges(true);
        let seam_length: f32 = features
            .iter()
            .filter(|e| e.kind & SEAM != 0)
            .map(|e| math::distance(lod.mesh.points[e.a as usize], lod.mesh.points[e.b as usize]))
            .sum();
        // The seam runs along x = 0.5 from z = 0 to z = 1 and is straight in XZ.
        assert!(
            (seam_length - 1.0).abs() < 0.02,
            "seam length {seam_length}"
        );
        for edge in features.iter().filter(|e| e.kind & SEAM != 0) {
            for point in [edge.a, edge.b] {
                assert!((lod.mesh.points[point as usize][0] - 0.5).abs() < 1e-6);
            }
        }
        // Both materials are still there and each keeps its half of the area.
        let mut area = [0.0f64; 2];
        for tri in 0..lod.mesh.tris.len() {
            let [a, b, c] = lod.mesh.tri_positions(tri);
            area[lod.mesh.tri_material[tri] as usize] += f64::from(math::tri_area(a, b, c));
        }
        assert!((area[0] - area[1]).abs() < 0.02, "areas {area:?}");
    }

    #[test]
    fn locked_seams_keep_every_seam_vertex() {
        let mesh = shapes::seamed_grid(16, false);
        let settings = Settings {
            seam_mode: SeamMode::Locked,
            ..unlimited()
        };
        let lod = run(&mesh, &settings, 2);
        let seam_edges = lod
            .mesh
            .feature_edges(true)
            .iter()
            .filter(|e| e.kind & SEAM != 0)
            .count();
        assert_eq!(seam_edges, 16);
        assert!(lod.stopped_early);
    }

    #[test]
    fn error_limit_stops_before_the_target() {
        let mesh = shapes::sphere(48, 64, 0.05);
        let settings = Settings {
            max_error: 0.002,
            ..Settings::default()
        };
        let lod = run(&mesh, &settings, 10);
        assert!(lod.stopped_early);
        assert!(lod.mesh.tris.len() > 10);
        assert!(lod.error <= 0.002 * math::diagonal(&mesh.points) * 1.001);
    }

    #[test]
    fn closed_surface_stays_closed_and_manifold() {
        let mesh = shapes::sphere(40, 60, 0.03);
        let lod = run(&mesh, &unlimited(), 300);
        assert!(lod.mesh.tris.len() <= 300);
        assert!(lod.mesh.feature_edges(true).is_empty());
    }

    #[test]
    fn lod_chain_is_monotonic_and_cancellable() {
        let mesh = shapes::sphere(40, 60, 0.03);
        let lods = simplify(&mesh, &unlimited(), &[400, 1600, 100], &mut |_| true).unwrap();
        let counts: Vec<usize> = lods.iter().map(|l| l.mesh.tris.len()).collect();
        assert!(counts[0] <= 1600 && counts[1] <= 400 && counts[2] <= 100);
        assert!(counts[0] > counts[1] && counts[1] > counts[2]);
        assert!(simplify(&mesh, &unlimited(), &[100], &mut |f| f < 0.5).is_none());
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use crate::mesh::shapes;

    /// `cargo test --release -p smart_lod_batcher bench -- --ignored --nocapture`
    #[test]
    #[ignore = "timing only"]
    fn million_triangle_sphere() {
        let mesh = shapes::sphere(708, 708, 0.02);
        let started = std::time::Instant::now();
        let settings = Settings {
            max_error: f32::INFINITY,
            ..Settings::default()
        };
        let lods = simplify(&mesh, &settings, &[20_000, 5_000], &mut |_| true).unwrap();
        println!(
            "{} tris -> {:?} in {:.2} s, error {:?}",
            mesh.tris.len(),
            lods.iter().map(|l| l.mesh.tris.len()).collect::<Vec<_>>(),
            started.elapsed().as_secs_f64(),
            lods.iter().map(|l| l.error).collect::<Vec<_>>()
        );
    }
}
