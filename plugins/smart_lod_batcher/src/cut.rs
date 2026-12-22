//! Cuts the mesh along the painted strokes.
//!
//! A decimated sculpt has no edges where the user paints; following the nearest
//! existing edges gives a jagged seam. Here the triangles are split instead: the stroke
//! is walked across the surface from sample to sample, every edge it crosses gets a new
//! vertex exactly on the line, and the pieces of the line become mesh edges. The seam
//! of the UV map is then as smooth as the stroke, independent of the triangulation.
//!
//! The source mesh is not touched: the cut works on a copy that only the UV stage uses.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::charts::edge_key;
use crate::math::{self, V3};
use crate::mesh::WorkMesh;
use crate::paint::{joined_paths, Baked, Stroke, SurfacePoint};

/// A crossing closer than this share of an edge to one of its ends uses that end
/// instead of a new vertex: no needle triangles, at the price of a deviation that is
/// small against the edge.
const SNAP: f32 = 0.04;
/// Safety net against walking in circles on broken geometry.
const MAX_STEPS: usize = 200_000;
/// Steps without getting closer to the target after which a walk gives up.
const MAX_STALL: usize = 4096;

/// Where a point lies relative to a triangle.
enum Location {
    Vertex(u32),
    /// On the edge between two points, at parameter `t` from the first.
    Edge(u32, u32, f32),
    Inside(u32),
}

struct Cutter {
    mesh: WorkMesh,
    /// Triangles around each point: the original lists in compressed rows …
    offsets: Vec<u32>,
    rows: Vec<u32>,
    /// … and the current list for every point whose surroundings were changed.
    changed: HashMap<u32, Vec<u32>>,
    /// For every triangle the original triangle it is a piece of.
    root: Vec<u32>,
    /// All current pieces of an original triangle that has been split.
    pieces: HashMap<u32, Vec<u32>>,
    seams: HashSet<u64>,
    gaps: usize,
}

impl Cutter {
    fn new(source: &WorkMesh) -> Self {
        let mesh = source.clone();
        let mut offsets = vec![0u32; mesh.points.len() + 1];
        for tri in 0..mesh.tris.len() {
            for point in mesh.tri_points(tri) {
                offsets[point as usize + 1] += 1;
            }
        }
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        let mut fill = offsets.clone();
        let mut rows = vec![0u32; offsets[offsets.len() - 1] as usize];
        for tri in 0..mesh.tris.len() {
            for point in mesh.tri_points(tri) {
                rows[fill[point as usize] as usize] = tri as u32;
                fill[point as usize] += 1;
            }
        }
        Self {
            root: (0..mesh.tris.len() as u32).collect(),
            mesh,
            offsets,
            rows,
            changed: HashMap::new(),
            pieces: HashMap::new(),
            seams: HashSet::new(),
            gaps: 0,
        }
    }

    fn fan(&self, point: u32) -> &[u32] {
        if let Some(list) = self.changed.get(&point) {
            return list;
        }
        let p = point as usize;
        if p + 1 < self.offsets.len() {
            &self.rows[self.offsets[p] as usize..self.offsets[p + 1] as usize]
        } else {
            &[]
        }
    }

    fn fan_mut(&mut self, point: u32) -> &mut Vec<u32> {
        if !self.changed.contains_key(&point) {
            let list = self.fan(point).to_vec();
            self.changed.insert(point, list);
        }
        self.changed.entry(point).or_default()
    }

    fn position(&self, point: u32) -> V3 {
        self.mesh.points[point as usize]
    }

    fn add_triangle(&mut self, wedges: [u32; 3], like: u32) -> u32 {
        let tri = self.mesh.tris.len() as u32;
        self.mesh.tris.push(wedges);
        self.mesh
            .tri_material
            .push(self.mesh.tri_material[like as usize]);
        let root = self.root[like as usize];
        self.root.push(root);
        self.pieces
            .entry(root)
            .or_insert_with(|| vec![root])
            .push(tri);
        for wedge in wedges {
            let point = self.mesh.wedge_point[wedge as usize];
            self.fan_mut(point).push(tri);
        }
        tri
    }

    fn new_wedge(&mut self, point: u32, normal: V3, uv: [f32; 2]) -> u32 {
        self.mesh.wedge_point.push(point);
        self.mesh.wedge_normal.push(math::normalize(normal));
        self.mesh.wedge_uv.push(uv);
        (self.mesh.wedge_point.len() - 1) as u32
    }

    /// Puts a new point on the edge `p – q` at parameter `t` from `p` and splits every
    /// triangle on that edge in two. A seam along the edge continues over the new point.
    fn split_edge(&mut self, p: u32, q: u32, t: f32) -> u32 {
        let point = self.mesh.points.len() as u32;
        self.mesh
            .points
            .push(math::lerp(self.position(p), self.position(q), t));
        self.changed.insert(point, Vec::new());
        if self.seams.remove(&edge_key(p, q)) {
            self.seams.insert(edge_key(p, point));
            self.seams.insert(edge_key(point, q));
        }
        // Triangles that share their wedges at the edge share the new wedge too, so a
        // smooth surface stays smooth and a hard edge stays hard.
        let mut made: Vec<((u32, u32), u32)> = Vec::new();
        let around: Vec<u32> = self.fan(p).to_vec();
        for tri in around {
            let wedges = self.mesh.tris[tri as usize];
            let points = wedges.map(|w| self.mesh.wedge_point[w as usize]);
            let (Some(ip), Some(iq)) = (
                points.iter().position(|x| *x == p),
                points.iter().position(|x| *x == q),
            ) else {
                continue;
            };
            let (wp, wq) = (wedges[ip], wedges[iq]);
            let wedge = match made.iter().find(|(key, _)| *key == (wp, wq)) {
                Some((_, wedge)) => *wedge,
                None => {
                    let normal = math::lerp(
                        self.mesh.wedge_normal[wp as usize],
                        self.mesh.wedge_normal[wq as usize],
                        t,
                    );
                    let (a, b) = (
                        self.mesh.wedge_uv[wp as usize],
                        self.mesh.wedge_uv[wq as usize],
                    );
                    let uv = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                    let wedge = self.new_wedge(point, normal, uv);
                    made.push(((wp, wq), wedge));
                    wedge
                }
            };
            // The triangle keeps the half at `p`; the half at `q` is a new triangle.
            let mut near = wedges;
            near[iq] = wedge;
            let mut far = wedges;
            far[ip] = wedge;
            self.mesh.tris[tri as usize] = near;
            self.fan_mut(q).retain(|x| *x != tri);
            self.fan_mut(point).push(tri);
            self.add_triangle(far, tri);
        }
        point
    }

    /// Puts a new point inside a triangle and splits it in three.
    fn split_triangle(&mut self, tri: u32, position: V3) -> u32 {
        let wedges = self.mesh.tris[tri as usize];
        let corners = wedges.map(|w| self.position(self.mesh.wedge_point[w as usize]));
        let weights = barycentric(position, corners);
        let point = self.mesh.points.len() as u32;
        self.mesh.points.push(position);
        self.changed.insert(point, Vec::new());
        let mut normal = [0.0f32; 3];
        let mut uv = [0.0f32; 2];
        for (k, wedge) in wedges.iter().enumerate() {
            normal = math::add(
                normal,
                math::scale(self.mesh.wedge_normal[*wedge as usize], weights[k]),
            );
            uv[0] += self.mesh.wedge_uv[*wedge as usize][0] * weights[k];
            uv[1] += self.mesh.wedge_uv[*wedge as usize][1] * weights[k];
        }
        let wedge = self.new_wedge(point, normal, uv);
        // (0, 1, new) stays in place, the other two are new.
        let third = self.mesh.wedge_point[wedges[2] as usize];
        self.mesh.tris[tri as usize] = [wedges[0], wedges[1], wedge];
        self.fan_mut(third).retain(|x| *x != tri);
        self.fan_mut(point).push(tri);
        self.add_triangle([wedges[1], wedges[2], wedge], tri);
        self.add_triangle([wedges[2], wedges[0], wedge], tri);
        point
    }

    /// Classifies `position` (assumed to lie in the triangle) as corner, edge or inside.
    fn classify(&self, tri: u32, position: V3) -> Location {
        let points = self.mesh.tri_points(tri as usize);
        let corners = points.map(|p| self.position(p));
        let weights = barycentric(position, corners);
        for k in 0..3 {
            if weights[k] > 1.0 - SNAP {
                return Location::Vertex(points[k]);
            }
        }
        for k in 0..3 {
            if weights[k] < SNAP {
                let (i, j) = ((k + 1) % 3, (k + 2) % 3);
                let t = weights[j] / (weights[i] + weights[j]).max(f32::MIN_POSITIVE);
                return Location::Edge(points[i], points[j], t);
            }
        }
        Location::Inside(tri)
    }

    /// Makes `location` a point of the mesh.
    fn insert(&mut self, location: Location, position: V3) -> u32 {
        match location {
            Location::Vertex(point) => point,
            Location::Edge(p, q, t) => self.split_edge(p, q, t),
            Location::Inside(tri) => self.split_triangle(tri, position),
        }
    }

    /// The mesh point for the first sample of a stroke.
    fn start(&mut self, sample: &SurfacePoint) -> u32 {
        // The sample names a triangle of the source; it may have been split since.
        let root = sample.tri;
        let candidates = self
            .pieces
            .get(&root)
            .cloned()
            .unwrap_or_else(|| vec![root]);
        let mut best = (root, f32::INFINITY, sample.position);
        for tri in candidates {
            let [a, b, c] = self.mesh.tri_positions(tri as usize);
            let closest = math::closest_on_triangle(sample.position, a, b, c);
            let distance = math::distance(closest, sample.position);
            if distance < best.1 {
                best = (tri, distance, closest);
            }
        }
        let location = self.classify(best.0, best.2);
        self.insert(location, best.2)
    }

    /// Walks from the mesh point `from` to `target`, adding a seam edge for every piece,
    /// and returns the mesh point at the target. `None` if the surface ends on the way,
    /// or if the walk stops getting closer (broken geometry, a target that is not a
    /// number): every step can split an edge, so an endless walk grows the mesh.
    ///
    /// The path is the cut of the surface with the plane through the current point, the
    /// target and `normal` (the surface normal around the segment). Against one fixed
    /// plane every vertex has one side, so at a sharp fold there is still exactly one
    /// triangle the path continues in — laying the direction into each triangle's own
    /// plane instead can pick the wrong side of a fold and lose the way.
    fn walk(&mut self, from: u32, target: V3, normal: V3) -> Option<u32> {
        let mut current = from;
        let mut closest = f32::INFINITY;
        let mut stall = 0usize;
        for _ in 0..MAX_STEPS {
            let here = self.position(current);
            let to_target = math::sub(target, here);
            let remaining = math::length(to_target);
            if remaining <= f32::EPSILON * 16.0 {
                return Some(current);
            }
            if !remaining.is_finite() {
                return None;
            }
            if remaining < closest {
                closest = remaining;
                stall = 0;
            } else {
                stall += 1;
                if stall > MAX_STALL {
                    return None;
                }
            }
            let direction = math::scale(to_target, 1.0 / remaining);

            // The triangle at `current` that the line enters: the one whose far edge
            // the line crosses when it is laid into the triangle's plane.
            let mut step: Option<(u32, u32, u32, f32, f32)> = None;
            for &tri in self.fan(current) {
                let points = self.mesh.tri_points(tri as usize);
                let Some(at) = points.iter().position(|p| *p == current) else {
                    continue;
                };
                let (a, b) = (points[(at + 1) % 3], points[(at + 2) % 3]);
                let (pa, pb) = (self.position(a), self.position(b));
                let mut across = math::cross(direction, normal);
                if math::length(across) < 1e-6 {
                    // The segment runs along the normal (a step over a rim): fall back
                    // to the triangle's own plane.
                    across = math::cross(direction, math::tri_normal(here, pa, pb));
                }
                let (sa, sb) = (
                    math::dot(across, math::sub(pa, here)),
                    math::dot(across, math::sub(pb, here)),
                );
                if sa * sb > 0.0 || (sa == 0.0 && sb == 0.0) {
                    continue;
                }
                let t = sa / (sa - sb);
                if !t.is_finite() {
                    continue;
                }
                let crossing = math::lerp(pa, pb, t);
                let forward = math::dot(math::sub(crossing, here), direction);
                if forward <= 0.0 {
                    continue;
                }
                // Several triangles can qualify when the line runs along an edge; the
                // one that leads most directly towards the target wins.
                let quality = forward / math::distance(crossing, here).max(f32::MIN_POSITIVE);
                if step.is_none_or(|(.., best)| quality > best) {
                    step = Some((tri, a, b, t, quality));
                }
            }
            let (tri, a, b, t, _) = step?;
            let crossing = math::lerp(self.position(a), self.position(b), t);
            let reach = math::dot(math::sub(crossing, here), direction);

            if reach >= remaining {
                // The target lies in this triangle: make it a point and stop.
                let [p, q, r] = self.mesh.tri_positions(tri as usize);
                let on_surface = math::closest_on_triangle(target, p, q, r);
                let location = self.classify(tri, on_surface);
                let point = self.insert(location, on_surface);
                if point != current {
                    self.seams.insert(edge_key(current, point));
                }
                return Some(point);
            }
            let next = if t < SNAP {
                a
            } else if t > 1.0 - SNAP {
                b
            } else {
                self.split_edge(a, b, t)
            };
            self.seams.insert(edge_key(current, next));
            current = next;
        }
        None
    }

    fn stroke(&mut self, path: &[SurfacePoint]) {
        // A sample picked on a degenerate triangle can come without a position (NaN).
        // It must not become a mesh point: the stroke breaks there like at a gap.
        let finite = |p: &SurfacePoint| p.position.iter().all(|c| c.is_finite());
        let mut samples = path.iter();
        let Some(first) = samples.by_ref().find(|p| finite(p)) else {
            return;
        };
        let mut current = self.start(first);
        let mut previous_normal = first.normal;
        let mut broken = false;
        for sample in samples {
            if !finite(sample) {
                broken = true;
                continue;
            }
            if broken {
                broken = false;
                self.gaps += 1;
                current = self.start(sample);
                previous_normal = sample.normal;
                continue;
            }
            // Normals that point against each other (two sheets lying on top of each
            // other, like a lid resting on a rim) sum to almost nothing: the sum then has
            // no usable direction, and the sample's own normal is taken instead.
            let sum = math::add(previous_normal, sample.normal);
            let normal = if math::length(sum) > 1e-4 {
                math::normalize(sum)
            } else {
                sample.normal
            };
            previous_normal = sample.normal;
            match self.walk(current, sample.position, normal) {
                Some(point) => current = point,
                None => {
                    // The surface ended (hole, other shell): no bridge. The seam
                    // continues at the next sample.
                    self.gaps += 1;
                    current = self.start(sample);
                }
            }
        }
    }
}

/// Barycentric weights of `p` in the triangle, by projection onto its plane.
fn barycentric(p: V3, [a, b, c]: [V3; 3]) -> [f32; 3] {
    let (v0, v1, v2) = (math::sub(b, a), math::sub(c, a), math::sub(p, a));
    let (d00, d01, d11) = (math::dot(v0, v0), math::dot(v0, v1), math::dot(v1, v1));
    let (d20, d21) = (math::dot(v2, v0), math::dot(v2, v1));
    let denom = d00 * d11 - d01 * d01;
    if denom.abs() <= f32::MIN_POSITIVE {
        return [1.0, 0.0, 0.0];
    }
    let v = (d11 * d20 - d01 * d21) / denom;
    let w = (d00 * d21 - d01 * d20) / denom;
    [1.0 - v - w, v, w]
}

/// Cuts `source` along the strokes painted on mesh `mesh_index` and returns the cut
/// mesh together with its seam edges (point ids of the **returned** mesh).
///
/// Stroke ends within `snap` of another stroke are joined first, as in
/// [`crate::paint::bake`]. Without strokes the mesh comes back unchanged.
pub fn cut(
    source: &WorkMesh,
    mesh_index: u32,
    strokes: &[Arc<Stroke>],
    snap: f32,
) -> (WorkMesh, Baked) {
    let paths = joined_paths(mesh_index, strokes, snap);
    let mut baked = Baked::default();
    if paths.is_empty() {
        return (source.clone(), baked);
    }
    let mut cutter = Cutter::new(source);
    for path in &paths {
        cutter.stroke(path);
    }

    let mut uses: HashMap<u32, u32> = HashMap::new();
    for key in &cutter.seams {
        let (a, b) = ((key >> 32) as u32, *key as u32);
        *uses.entry(a).or_default() += 1;
        *uses.entry(b).or_default() += 1;
        baked.edges.push((a, b));
    }
    baked.edges.sort_unstable();
    baked.gaps = cutter.gaps;
    // A seam end is loose unless it sits on an open border of the mesh: there, some
    // edge at the point belongs to one triangle only.
    for (&point, &count) in &uses {
        if count != 1 {
            continue;
        }
        let mut edge_uses: HashMap<u32, u32> = HashMap::new();
        for &tri in cutter.fan(point) {
            for other in cutter.mesh.tri_points(tri as usize) {
                if other != point {
                    *edge_uses.entry(other).or_default() += 1;
                }
            }
        }
        if !edge_uses.values().any(|n| *n == 1) {
            baked.open_ends += 1;
        }
    }
    (cutter.mesh, baked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charts::{user_charts, Topology};
    use crate::mesh::shapes;

    /// A stroke on the flat grid at height `z`, from x = 0.11 to x = 0.89, sampled
    /// coarsely — far fewer samples than triangles it crosses.
    fn straight_stroke(mesh: &WorkMesh, n: usize, z: f32) -> Arc<Stroke> {
        let points = (0..=6)
            .map(|i| {
                let x = 0.11 + 0.13 * i as f32;
                // Find the grid triangle under the point.
                let (cx, cz) = (
                    ((x * n as f32) as usize).min(n - 1),
                    ((z * n as f32) as usize).min(n - 1),
                );
                let first = (cz * n + cx) * 2;
                let position = [x, 0.0, z];
                let tri = (first..first + 2)
                    .min_by(|a, b| {
                        let d = |t: usize| {
                            let [p, q, r] = mesh.tri_positions(t);
                            math::distance(position, math::closest_on_triangle(position, p, q, r))
                        };
                        d(*a).total_cmp(&d(*b))
                    })
                    .unwrap();
                SurfacePoint {
                    position,
                    normal: [0.0, 1.0, 0.0],
                    mesh: 0,
                    tri: tri as u32,
                }
            })
            .collect();
        Arc::new(Stroke { points })
    }

    fn seam_points(mesh: &WorkMesh, baked: &Baked) -> Vec<V3> {
        let mut points: Vec<u32> = baked.edges.iter().flat_map(|(a, b)| [*a, *b]).collect();
        points.sort_unstable();
        points.dedup();
        points.iter().map(|p| mesh.points[*p as usize]).collect()
    }

    #[test]
    fn seam_lies_exactly_on_the_stroke_not_on_the_grid() {
        let n = 10;
        let source = shapes::grid(n, |_, _| 0.0, false);
        // z = 0.537 runs between the grid rows (0.5 and 0.6): no existing edge fits.
        let (cut_mesh, baked) = cut(&source, 0, &[straight_stroke(&source, n, 0.537)], 0.0);
        assert_eq!(baked.gaps, 0);
        assert!(cut_mesh.tris.len() > source.tris.len());
        let points = seam_points(&cut_mesh, &baked);
        assert!(points.len() > 10);
        for p in &points {
            assert!(
                (p[2] - 0.537).abs() < 1e-5,
                "seam point off the line: {p:?}"
            );
            assert!(p[0] > 0.10 && p[0] < 0.90);
        }
        // One unbranched path from end to end.
        let mut uses: HashMap<u32, u32> = HashMap::new();
        for (a, b) in &baked.edges {
            *uses.entry(*a).or_default() += 1;
            *uses.entry(*b).or_default() += 1;
        }
        assert_eq!(uses.values().filter(|n| **n == 1).count(), 2);
        assert!(uses.values().all(|n| *n <= 2));
        assert_eq!(baked.open_ends, 2);
        // Seam length equals stroke length: no zigzag.
        let length: f32 = baked
            .edges
            .iter()
            .map(|(a, b)| {
                math::distance(cut_mesh.points[*a as usize], cut_mesh.points[*b as usize])
            })
            .sum();
        assert!((length - 0.78).abs() < 1e-4, "seam length {length}");
    }

    #[test]
    fn cutting_keeps_the_surface_and_stays_manifold() {
        let n = 10;
        let source = shapes::grid(n, |u, v| (u * 5.0).sin() * (v * 4.0).cos() * 0.05, true);
        let stroke = straight_stroke(&source, n, 0.537);
        // Put the samples onto the bumpy surface.
        let lifted: Vec<SurfacePoint> = stroke
            .points
            .iter()
            .map(|p| {
                let [a, b, c] = source.tri_positions(p.tri as usize);
                SurfacePoint {
                    position: math::closest_on_triangle(p.position, a, b, c),
                    ..*p
                }
            })
            .collect();
        let (cut_mesh, baked) = cut(&source, 0, &[Arc::new(Stroke { points: lifted })], 0.0);
        assert_eq!(baked.gaps, 0);
        assert!((cut_mesh.surface_area() - source.surface_area()).abs() < 1e-3);
        // Still only the outer border as feature edges: no cracks, no doubled edges.
        let features = cut_mesh.feature_edges(false);
        assert!(features.iter().all(|e| e.kind == crate::mesh::BORDER));
        assert_eq!(features.len(), source.feature_edges(false).len());
        // UVs were interpolated: they still equal the XZ position.
        for (w, uv) in cut_mesh.wedge_uv.iter().enumerate() {
            let p = cut_mesh.points[cut_mesh.wedge_point[w] as usize];
            assert!((uv[0] - p[0]).abs() < 1e-5 && (uv[1] - p[2]).abs() < 1e-5);
        }
        assert!(cut_mesh.tris.iter().enumerate().all(|(t, _)| {
            let [a, b, c] = cut_mesh.tri_positions(t);
            math::tri_area(a, b, c) > 0.0
        }));
    }

    #[test]
    fn crossing_strokes_meet_in_one_point_and_split_the_grid_in_four() {
        let n = 10;
        let source = shapes::grid(n, |_, _| 0.0, false);
        let across = |z: f32, swap: bool| {
            let stroke = straight_stroke(&source, n, z);
            let mut points = stroke.points.clone();
            // Stretch to the borders so the strokes divide the whole sheet.
            let count = points.len();
            for (i, p) in points.iter_mut().enumerate() {
                let x = i as f32 / (count - 1) as f32;
                p.position = if swap { [z, 0.0, x] } else { [x, 0.0, z] };
                let (cx, cz) = (
                    ((p.position[0] * n as f32) as usize).min(n - 1),
                    ((p.position[2] * n as f32) as usize).min(n - 1),
                );
                let first = (cz * n + cx) * 2;
                let position = p.position;
                p.tri = (first..first + 2)
                    .min_by(|a, b| {
                        let d = |t: usize| {
                            let [p, q, r] = source.tri_positions(t);
                            math::distance(position, math::closest_on_triangle(position, p, q, r))
                        };
                        d(*a).total_cmp(&d(*b))
                    })
                    .unwrap() as u32;
            }
            Arc::new(Stroke { points })
        };
        let strokes = [across(0.537, false), across(0.431, true)];
        let (cut_mesh, baked) = cut(&source, 0, &strokes, 0.0);
        assert_eq!(baked.gaps, 0);
        assert_eq!(baked.open_ends, 0, "both strokes end on the border");
        let mut topology = Topology::new(&cut_mesh, &baked.edges);
        let mut labels = Vec::new();
        let charts = user_charts(&cut_mesh, &mut topology, &mut labels, 1);
        assert_eq!(charts.len(), 4);
        // The crossing is a single point with four seam edges.
        let mut uses: HashMap<u32, u32> = HashMap::new();
        for (a, b) in &baked.edges {
            *uses.entry(*a).or_default() += 1;
            *uses.entry(*b).or_default() += 1;
        }
        let crossings: Vec<_> = uses.iter().filter(|(_, n)| **n == 4).collect();
        assert_eq!(crossings.len(), 1);
        let p = cut_mesh.points[*crossings[0].0 as usize];
        assert!(
            (p[0] - 0.431).abs() < 1e-4 && (p[2] - 0.537).abs() < 1e-4,
            "{p:?}"
        );
    }

    /// The user's case: a loop painted between the rows of a coarse mesh must give a
    /// smooth island border, on the highpoly and after the reduction.
    #[test]
    fn painted_loop_gives_a_smooth_seam_that_survives_the_reduction() {
        use crate::paint::Picker;
        use crate::simplify::{simplify, Settings};
        use crate::uvgen::{generate, UvSettings};
        use crate::validate::compare;

        let sources = vec![shapes::sphere(24, 32, 0.0)];
        let picker = Picker::build(&sources, &mut |_| true).unwrap();
        // A circle of latitude at y = 0.13: between two rings of the sphere (0 and 0.1305
        // would be rings for other tessellations; 24 rings put them at 0 and ±0.13).
        let height = 0.07;
        let mut points: Vec<SurfacePoint> = (0..48)
            .map(|i| {
                let angle = i as f32 / 48.0 * std::f32::consts::TAU;
                let origin = [3.0 * angle.cos(), height, 3.0 * angle.sin()];
                let direction = [-angle.cos(), 0.0, -angle.sin()];
                picker.raycast(&sources, origin, direction).expect("sphere")
            })
            .collect();
        points.push(points[0]);
        let strokes = [Arc::new(Stroke { points })];

        let (cut_mesh, baked) = cut(&sources[0], 0, &strokes, 0.0);
        assert_eq!((baked.gaps, baked.open_ends), (0, 0));
        for p in seam_points(&cut_mesh, &baked) {
            assert!(
                (p[1] - height).abs() < 2e-3,
                "seam leaves the painted circle: {p:?}"
            );
        }
        // The edge-following bake of the same stroke zigzags between the rings.
        let jagged = crate::paint::bake(&sources[0], 0, &strokes, 0.0);
        let off_line = jagged
            .edges
            .iter()
            .flat_map(|(a, b)| [*a, *b])
            .map(|p| (sources[0].points[p as usize][1] - height).abs())
            .fold(0.0, f32::max);
        assert!(
            off_line > 0.05,
            "expected the old seam to be jagged, got {off_line}"
        );

        let settings = UvSettings {
            max_distortion: 4.0,
            ..UvSettings::default()
        };
        let uv = generate(&cut_mesh, &baked.edges, &settings, &mut |_, _| true).unwrap();
        assert_eq!(uv.report.charts, 2);
        let lod = simplify(
            &uv.mesh,
            &Settings {
                max_error: f32::INFINITY,
                uv_border_tolerance: 2.0 / 2048.0,
                ..Settings::default()
            },
            &[uv.mesh.tris.len() / 8],
            &mut |_| true,
        )
        .unwrap()
        .remove(0);
        let v = compare(&uv.mesh, &lod.mesh);
        assert!(v.problems().is_empty(), "{:?}", v.problems());
        assert_eq!(v.uv_after.islands, 2);
        // The seam of the lowpoly is still the painted circle …
        for edge in lod.mesh.feature_edges(false) {
            if edge.kind & crate::mesh::SEAM != 0 {
                for point in [edge.a, edge.b] {
                    let y = lod.mesh.points[point as usize][1];
                    assert!((y - height).abs() < 2e-3, "lowpoly seam at y = {y}");
                }
            }
        }
        // … and it could be thinned out: a smooth line needs few vertices.
        assert!(v.seams.length_after > v.seams.length_before * 0.95);
        let before = uv
            .mesh
            .feature_edges(false)
            .iter()
            .filter(|e| e.kind & crate::mesh::SEAM != 0)
            .count();
        let after = lod
            .mesh
            .feature_edges(false)
            .iter()
            .filter(|e| e.kind & crate::mesh::SEAM != 0)
            .count();
        assert!(after * 2 < before, "seam edges {before} -> {after}");
    }
    /// The teapot case: the lid rests on the rim of the body, two sheets on top of each
    /// other with opposite normals, and the plane cut through both reaches the poles,
    /// where the picker finds degenerate triangles and returns samples without a
    /// position. The walk towards such a sample used to split edges at NaN, every step
    /// doubling a fan, for up to `MAX_STEPS` steps: hours instead of milliseconds.
    #[test]
    fn stacked_sheets_with_opposite_normals_and_a_broken_sample_cut_quickly() {
        let n = 10;
        let row = (n + 1) as u32;
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut indices = Vec::new();
        for (sheet, up) in [(0u32, 1.0f32), (1, -1.0)] {
            let base = sheet * row * row;
            for z in 0..=n {
                for x in 0..=n {
                    positions.push([x as f32 / n as f32, 0.0, z as f32 / n as f32]);
                    normals.push([0.0, up, 0.0]);
                }
            }
            for z in 0..n as u32 {
                for x in 0..n as u32 {
                    let i = base + z * row + x;
                    // The lower sheet is wound the other way: it faces down.
                    indices.extend_from_slice(&if up > 0.0 {
                        [i, i + row, i + 1, i + 1, i + row, i + row + 1]
                    } else {
                        [i, i + 1, i + row, i + 1, i + row + 1, i + row]
                    });
                }
            }
        }
        let uvs = vec![[0.0, 0.0]; positions.len()];
        let sections = [crate::mesh::SectionRange {
            material: 0,
            first_index: 0,
            index_count: indices.len() as u32,
        }];
        let source = WorkMesh::from_arrays(
            "lid_on_rim",
            &positions,
            &normals,
            &uvs,
            &indices,
            &sections,
        );
        let lower = (n * n * 2) as u32;

        // The stroke hops between the sheets: neighbouring normals cancel out.
        let flat = straight_stroke(&shapes::grid(n, |_, _| 0.0, false), n, 0.537);
        let mut points: Vec<SurfacePoint> = flat
            .points
            .iter()
            .enumerate()
            .map(|(i, p)| SurfacePoint {
                tri: if i % 2 == 1 { p.tri + lower } else { p.tri },
                normal: [0.0, if i % 2 == 1 { -1.0 } else { 1.0 }, 0.0],
                ..*p
            })
            .collect();
        // What the picker returns on a degenerate triangle.
        points[3] = SurfacePoint {
            position: [f32::NAN; 3],
            normal: [0.0; 3],
            ..points[3]
        };

        let started = std::time::Instant::now();
        let (cut_mesh, baked) = cut(&source, 0, &[Arc::new(Stroke { points })], 0.0);
        let took = started.elapsed();
        assert!(took.as_secs_f32() < 1.0, "cut took {took:?}");
        assert!(
            cut_mesh.points.iter().flatten().all(|c| c.is_finite()),
            "NaN point in the cut mesh"
        );
        // The broken sample is skipped like a hole; the rest of the stroke is cut.
        assert_eq!(baked.gaps, 1);
        assert!(baked.edges.len() >= 10, "{} seam edges", baked.edges.len());
        for p in seam_points(&cut_mesh, &baked) {
            assert!(
                (p[2] - 0.537).abs() < 1e-5 && p[1] == 0.0,
                "seam point off the line: {p:?}"
            );
        }
    }
}
