//! Bounding volume hierarchy over arbitrary primitives (triangles, line segments).
//! Used for ray casts while painting and for nearest-point queries in the validation.

use crate::math::{self, V3};

#[derive(Clone, Copy)]
struct Node {
    min: V3,
    max: V3,
    /// Leaf: first entry in `order`. Inner node: index of the left child; the right
    /// child follows it.
    start: u32,
    /// 0 for inner nodes.
    count: u32,
}

pub struct Bvh {
    nodes: Vec<Node>,
    order: Vec<u32>,
}

const LEAF_SIZE: usize = 4;

fn grow(min: &mut V3, max: &mut V3, lo: V3, hi: V3) {
    for k in 0..3 {
        min[k] = min[k].min(lo[k]);
        max[k] = max[k].max(hi[k]);
    }
}

impl Bvh {
    /// `bounds(i)` returns the box of primitive `i` as (min, max).
    pub fn build(count: usize, bounds: impl Fn(usize) -> (V3, V3)) -> Self {
        let boxes: Vec<(V3, V3)> = (0..count).map(&bounds).collect();
        let centers: Vec<V3> = boxes
            .iter()
            .map(|(lo, hi)| math::lerp(*lo, *hi, 0.5))
            .collect();
        let mut this = Self {
            nodes: Vec::with_capacity(count / 2 + 1),
            order: (0..count as u32).collect(),
        };
        if count == 0 {
            return this;
        }
        this.nodes.push(Node {
            min: [0.0; 3],
            max: [0.0; 3],
            start: 0,
            count: count as u32,
        });
        // Explicit stack instead of recursion: (node, first, count).
        let mut stack = vec![(0usize, 0usize, count)];
        while let Some((node, first, len)) = stack.pop() {
            let mut min = [f32::INFINITY; 3];
            let mut max = [f32::NEG_INFINITY; 3];
            let mut center_min = [f32::INFINITY; 3];
            let mut center_max = [f32::NEG_INFINITY; 3];
            for &prim in &this.order[first..first + len] {
                let (lo, hi) = boxes[prim as usize];
                grow(&mut min, &mut max, lo, hi);
                let c = centers[prim as usize];
                grow(&mut center_min, &mut center_max, c, c);
            }
            this.nodes[node].min = min;
            this.nodes[node].max = max;
            let extent = math::sub(center_max, center_min);
            let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
                0
            } else if extent[1] >= extent[2] {
                1
            } else {
                2
            };
            if len <= LEAF_SIZE || extent[axis] <= 0.0 {
                this.nodes[node].start = first as u32;
                this.nodes[node].count = len as u32;
                continue;
            }
            let mid = len / 2;
            this.order[first..first + len].select_nth_unstable_by(mid, |a, b| {
                centers[*a as usize][axis].total_cmp(&centers[*b as usize][axis])
            });
            let left = this.nodes.len();
            let empty = Node {
                min: [0.0; 3],
                max: [0.0; 3],
                start: 0,
                count: 0,
            };
            this.nodes.push(empty);
            this.nodes.push(empty);
            this.nodes[node].start = left as u32;
            this.nodes[node].count = 0;
            stack.push((left, first, mid));
            stack.push((left + 1, first + mid, len - mid));
        }
        this
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn box_distance_squared(node: &Node, p: V3) -> f32 {
        let mut d = 0.0;
        for k in 0..3 {
            let outside = (node.min[k] - p[k]).max(p[k] - node.max[k]).max(0.0);
            d += outside * outside;
        }
        d
    }

    /// Nearest primitive to `p`. `distance(i)` is the exact distance to primitive `i`.
    pub fn nearest(&self, p: V3, mut distance: impl FnMut(u32) -> f32) -> Option<(u32, f32)> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut best: Option<(u32, f32)> = None;
        let mut stack = vec![0u32];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index as usize];
            let limit = best.map_or(f32::INFINITY, |(_, d)| d * d);
            if Self::box_distance_squared(node, p) > limit {
                continue;
            }
            if node.count > 0 {
                for &prim in &self.order[node.start as usize..(node.start + node.count) as usize] {
                    let d = distance(prim);
                    if best.is_none_or(|(_, b)| d < b) {
                        best = Some((prim, d));
                    }
                }
                continue;
            }
            // Visit the nearer child first so the farther one is usually pruned.
            let (left, right) = (node.start, node.start + 1);
            let dl = Self::box_distance_squared(&self.nodes[left as usize], p);
            let dr = Self::box_distance_squared(&self.nodes[right as usize], p);
            if dl < dr {
                stack.push(right);
                stack.push(left);
            } else {
                stack.push(left);
                stack.push(right);
            }
        }
        best
    }

    /// Entry distance of the ray into the node's box, if it hits before `limit`.
    fn box_entry(node: &Node, origin: V3, inverse: V3, limit: f32) -> Option<f32> {
        let mut near = 0.0f32;
        let mut far = limit;
        for k in 0..3 {
            if inverse[k].is_infinite() {
                // Parallel to this slab. An origin exactly on a face would give
                // 0 · ∞ = NaN below and cull both boxes that share the face.
                if origin[k] < node.min[k] || origin[k] > node.max[k] {
                    return None;
                }
                continue;
            }
            let t0 = (node.min[k] - origin[k]) * inverse[k];
            let t1 = (node.max[k] - origin[k]) * inverse[k];
            near = near.max(t0.min(t1));
            far = far.min(t0.max(t1));
        }
        (near <= far).then_some(near)
    }

    /// First primitive hit by the ray. `hit(i)` returns the ray parameter of the hit
    /// with primitive `i`, if any.
    pub fn raycast(
        &self,
        origin: V3,
        direction: V3,
        mut hit: impl FnMut(u32) -> Option<f32>,
    ) -> Option<(u32, f32)> {
        if self.nodes.is_empty() {
            return None;
        }
        let inverse = direction.map(|d| if d != 0.0 { 1.0 / d } else { f32::INFINITY });
        let mut best: Option<(u32, f32)> = None;
        let mut stack = vec![0u32];
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index as usize];
            let limit = best.map_or(f32::INFINITY, |(_, t)| t);
            if Self::box_entry(node, origin, inverse, limit).is_none() {
                continue;
            }
            if node.count > 0 {
                for &prim in &self.order[node.start as usize..(node.start + node.count) as usize] {
                    if let Some(t) = hit(prim) {
                        if t >= 0.0 && best.is_none_or(|(_, b)| t < b) {
                            best = Some((prim, t));
                        }
                    }
                }
                continue;
            }
            let (left, right) = (node.start, node.start + 1);
            let tl = Self::box_entry(&self.nodes[left as usize], origin, inverse, limit);
            let tr = Self::box_entry(&self.nodes[right as usize], origin, inverse, limit);
            match (tl, tr) {
                (Some(a), Some(b)) if a <= b => {
                    stack.push(right);
                    stack.push(left);
                }
                (Some(_), Some(_)) => {
                    stack.push(left);
                    stack.push(right);
                }
                (Some(_), None) => stack.push(left),
                (None, Some(_)) => stack.push(right),
                (None, None) => {}
            }
        }
        best
    }
}

/// Möller–Trumbore: ray parameter and barycentric (u, v) of the hit, both sides.
pub fn ray_triangle(origin: V3, direction: V3, a: V3, b: V3, c: V3) -> Option<(f32, f32, f32)> {
    let e1 = math::sub(b, a);
    let e2 = math::sub(c, a);
    let p = math::cross(direction, e2);
    let det = math::dot(e1, p);
    if det.abs() < 1e-20 {
        return None;
    }
    // A ray through an edge shared by two triangles must hit at least one of them.
    // With exact bounds rounding can put it just outside both, and the ray slips
    // through a closed surface; a hair of overlap costs nothing for picking.
    const EDGE: f32 = 1e-6;
    let inv = 1.0 / det;
    let s = math::sub(origin, a);
    let u = math::dot(s, p) * inv;
    if !(-EDGE..=1.0 + EDGE).contains(&u) {
        return None;
    }
    let q = math::cross(s, e1);
    let v = math::dot(direction, q) * inv;
    if v < -EDGE || u + v > 1.0 + EDGE {
        return None;
    }
    let t = math::dot(e2, q) * inv;
    (t >= 0.0).then_some((t, u, v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;

    #[test]
    fn ray_hits_the_near_side_of_a_sphere() {
        let mesh = shapes::sphere(32, 48, 0.0);
        let bvh = Bvh::build(mesh.tris.len(), |t| math::bounds(&mesh.tri_positions(t)));
        let origin = [0.3, 0.2, 5.0];
        let direction = [0.0, 0.0, -1.0];
        let (tri, t) = bvh
            .raycast(origin, direction, |t| {
                let [a, b, c] = mesh.tri_positions(t as usize);
                ray_triangle(origin, direction, a, b, c).map(|hit| hit.0)
            })
            .expect("hit");
        let z = 5.0 - t;
        assert!(z > 0.0, "hit the far side");
        let expected = (1.0f32 - 0.3 * 0.3 - 0.2 * 0.2).sqrt();
        assert!((z - expected).abs() < 0.01, "z {z} expected {expected}");
        // Brute force agrees.
        let brute = (0..mesh.tris.len())
            .filter_map(|t| {
                let [a, b, c] = mesh.tri_positions(t);
                ray_triangle(origin, direction, a, b, c).map(|hit| (t as u32, hit.0))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert_eq!(brute.0, tri);
        assert!(bvh
            .raycast([3.0, 3.0, 5.0], direction, |_| panic!(
                "box test must reject"
            ))
            .is_none());
    }

    #[test]
    fn nearest_matches_brute_force() {
        let mesh = shapes::sphere(16, 24, 0.1);
        let bvh = Bvh::build(mesh.tris.len(), |t| math::bounds(&mesh.tri_positions(t)));
        let distance = |p: V3, t: usize| {
            let [a, b, c] = mesh.tri_positions(t);
            math::distance(p, math::closest_on_triangle(p, a, b, c))
        };
        for p in [[2.0, 0.5, -0.3], [0.1, 0.0, 0.2], [-0.7, -0.9, 0.4]] {
            let (_, found) = bvh.nearest(p, |t| distance(p, t as usize)).unwrap();
            let brute = (0..mesh.tris.len())
                .map(|t| distance(p, t))
                .fold(f32::INFINITY, f32::min);
            assert!((found - brute).abs() < 1e-6);
        }
    }
}
