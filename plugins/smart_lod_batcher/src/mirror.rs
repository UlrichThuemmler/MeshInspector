//! Mirrored lowpoly: one half of a symmetric mesh is reduced, the other half is its
//! exact mirror image.
//!
//! The mesh with UVs is clipped at the mirror plane ([`half`]); the cut is an open
//! border the reduction keeps as a line, with every point of it staying on the plane.
//! [`unfold`] then adds the mirror image and welds the two along the plane. The image
//! needs UVs of its own: every island of the half gets a mirrored copy, and all islands
//! are packed anew ([`Layout`]). The same layout is applied to the clipped highpoly, so
//! the validation compares like with like and the lowpoly's UVs stay a subset of it.

use std::collections::HashMap;

use crate::bvh::Bvh;
use crate::charts::edge_key;
use crate::math::{self, V2, V3};
use crate::mesh::{WorkMesh, NONE};
use crate::pack;

/// The mirror plane of one mesh and the side the result is made from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MirrorPlane {
    /// 0 = X, 1 = Y, 2 = Z: the axis the plane is perpendicular to.
    pub axis: usize,
    pub offset: f32,
    /// Keep the side with the larger coordinates; the other one is replaced.
    pub positive: bool,
    /// Points closer to the plane than this are put onto it.
    pub snap: f32,
    /// A UV island of the kept side that stays within this distance of the plane is
    /// flattened onto it, see [`half`].
    pub crumbs: f32,
}

impl MirrorPlane {
    /// The plane for a mesh with the bounding-box diagonal `diagonal`, which sets the
    /// tolerances.
    pub fn new(axis: usize, offset: f32, positive: bool, diagonal: f32) -> Self {
        Self {
            axis: axis.min(2),
            offset,
            positive,
            snap: diagonal * 1e-5,
            crumbs: diagonal * 1e-3,
        }
    }

    /// Signed distance, positive on the kept side; 0 within the snap distance.
    fn height(&self, point: V3) -> f32 {
        let distance = point[self.axis] - self.offset;
        if distance.abs() <= self.snap {
            0.0
        } else if self.positive {
            distance
        } else {
            -distance
        }
    }

    pub fn reflect(&self, mut point: V3) -> V3 {
        point[self.axis] = 2.0 * self.offset - point[self.axis];
        point
    }

    fn on_plane(&self, point: V3) -> bool {
        point[self.axis] == self.offset
    }
}

/// A crossing closer than this share of an edge to one of its ends moves that end onto
/// the plane instead of cutting the edge. A little more than the share `cut` uses.
const NEAR_END: f32 = 0.05;

/// The part of `mesh` on the kept side of the plane, cut exactly along it: triangles
/// that cross are clipped, with normals and UVs interpolated; points within the snap
/// distance lie exactly on the plane afterwards. `None` if the plane does not cut the
/// mesh (everything on one side).
///
/// A "Seam auf der Spiegelebene" follows the plane only as closely as the triangles
/// allow. Where it runs a hair on the kept side, slivers of the other side's island
/// lie between it and the plane; they would become islands of their own — crumbs the
/// reduction cannot remove. Such islands are flattened onto the plane, which makes the
/// seam the cut.
pub fn half(mesh: &WorkMesh, plane: &MirrorPlane) -> Option<WorkMesh> {
    let mut height: Vec<f32> = mesh.points.iter().map(|p| plane.height(*p)).collect();
    if !height.iter().any(|h| *h > 0.0) || !height.iter().any(|h| *h < 0.0) {
        return None;
    }
    // Flattening one layer of crumbs can uncover the next; a few rounds are plenty.
    for _ in 0..8 {
        let (out, source) = clip(mesh, plane, &height);
        let (island, count) = islands(&out);
        let mut reach = vec![0.0f32; count];
        for (wedge, id) in island.iter().enumerate() {
            if *id != NONE {
                let position = out.points[out.wedge_point[wedge] as usize];
                let distance = (position[plane.axis] - plane.offset).abs();
                reach[*id as usize] = reach[*id as usize].max(distance);
            }
        }
        let mut flattened = false;
        for (wedge, id) in island.iter().enumerate() {
            let point = source[out.wedge_point[wedge] as usize];
            if *id != NONE && reach[*id as usize] <= plane.crumbs && point != NONE {
                flattened |= height[point as usize] != 0.0;
                height[point as usize] = 0.0;
            }
        }
        if !flattened {
            return (!out.tris.is_empty()).then_some(out);
        }
    }
    let (out, _) = clip(mesh, plane, &height);
    (!out.tris.is_empty()).then_some(out)
}

/// Clips `mesh` where `height` (per point, 0 = on the plane) changes its sign. Returns
/// the kept part and, for each of its points, the point of `mesh` it is ([`NONE`] for
/// the new points on the plane).
fn clip(mesh: &WorkMesh, plane: &MirrorPlane, height: &[f32]) -> (WorkMesh, Vec<u32>) {
    let mut height = height.to_vec();
    // A crossing very close to an end of its edge uses that end, as when a seam is cut
    // into the mesh (`cut`): a "Seam auf der Spiegelebene" made that way has vertices
    // a hair off the plane, and clipping beside them would leave needle triangles and
    // crumbs of the islands of the other side.
    let mut onto_plane = vec![false; mesh.points.len()];
    for tri in 0..mesh.tris.len() {
        let points = mesh.tri_points(tri);
        for i in 0..3 {
            let (a, b) = (points[i] as usize, points[(i + 1) % 3] as usize);
            let (ha, hb) = (height[a], height[b]);
            if (ha > 0.0 && hb < 0.0) || (ha < 0.0 && hb > 0.0) {
                let t = ha.abs() / (ha.abs() + hb.abs());
                onto_plane[a] |= t < NEAR_END;
                onto_plane[b] |= 1.0 - t < NEAR_END;
            }
        }
    }
    for (height, snap) in height.iter_mut().zip(&onto_plane) {
        if *snap {
            *height = 0.0;
        }
    }
    let mut out = WorkMesh {
        name: mesh.name.clone(),
        has_uv: mesh.has_uv,
        ..WorkMesh::default()
    };
    let mut source: Vec<u32> = Vec::new();
    let mut point_map = vec![NONE; mesh.points.len()];
    let mut wedge_map = vec![NONE; mesh.wedge_point.len()];
    let mut cut_points: HashMap<u64, u32> = HashMap::new();
    let mut cut_wedges: HashMap<(u32, u32), u32> = HashMap::new();

    for (tri, wedges) in mesh.tris.iter().enumerate() {
        let points = wedges.map(|w| mesh.wedge_point[w as usize]);
        let h = points.map(|p| height[p as usize]);
        // Nothing on the kept side, or a triangle lying in the plane: the latter would
        // coincide with its own mirror image.
        if !h.iter().any(|h| *h > 0.0) {
            continue;
        }
        let mut polygon: Vec<u32> = Vec::with_capacity(4);
        for i in 0..3 {
            let j = (i + 1) % 3;
            if h[i] >= 0.0 {
                let wedge = wedges[i] as usize;
                if wedge_map[wedge] == NONE {
                    let point = points[i] as usize;
                    if point_map[point] == NONE {
                        point_map[point] = out.points.len() as u32;
                        let mut position = mesh.points[point];
                        if h[i] == 0.0 {
                            position[plane.axis] = plane.offset;
                        }
                        out.points.push(position);
                        source.push(point as u32);
                    }
                    wedge_map[wedge] = out.wedge_point.len() as u32;
                    out.wedge_point.push(point_map[point]);
                    out.wedge_normal.push(mesh.wedge_normal[wedge]);
                    out.wedge_uv.push(mesh.wedge_uv[wedge]);
                }
                polygon.push(wedge_map[wedge]);
            }
            if (h[i] > 0.0 && h[j] < 0.0) || (h[i] < 0.0 && h[j] > 0.0) {
                // Always from the smaller to the larger point id, so both triangles at
                // the edge get the same point to the last bit.
                let (a, b) = if points[i] < points[j] {
                    (i, j)
                } else {
                    (j, i)
                };
                let t = (h[a] / (h[a] - h[b])).clamp(0.0, 1.0);
                let point = *cut_points
                    .entry(edge_key(points[a], points[b]))
                    .or_insert_with(|| {
                        let mut position = math::lerp(
                            mesh.points[points[a] as usize],
                            mesh.points[points[b] as usize],
                            t,
                        );
                        position[plane.axis] = plane.offset;
                        out.points.push(position);
                        source.push(NONE);
                        (out.points.len() - 1) as u32
                    });
                let (wa, wb) = (wedges[a] as usize, wedges[b] as usize);
                let wedge = *cut_wedges.entry((wedges[a], wedges[b])).or_insert_with(|| {
                    out.wedge_point.push(point);
                    out.wedge_normal.push(math::normalize(math::lerp(
                        mesh.wedge_normal[wa],
                        mesh.wedge_normal[wb],
                        t,
                    )));
                    let (ua, ub) = (mesh.wedge_uv[wa], mesh.wedge_uv[wb]);
                    out.wedge_uv
                        .push([ua[0] + (ub[0] - ua[0]) * t, ua[1] + (ub[1] - ua[1]) * t]);
                    (out.wedge_point.len() - 1) as u32
                });
                polygon.push(wedge);
            }
        }
        for k in 1..polygon.len().saturating_sub(1) {
            let corners = [polygon[0], polygon[k], polygon[k + 1]];
            let p = corners.map(|w| out.wedge_point[w as usize]);
            // A cut through a corner can repeat a point; such a sliver has no area.
            if p[0] != p[1] && p[1] != p[2] && p[2] != p[0] {
                out.tris.push(corners);
                out.tri_material.push(mesh.tri_material[tri]);
            }
        }
    }
    (out, source)
}

/// How far `mesh` is from being symmetric about the plane: the largest distance of a
/// mirrored point to the surface, sampled over the points of both sides.
pub fn asymmetry(mesh: &WorkMesh, plane: &MirrorPlane) -> f32 {
    if mesh.tris.is_empty() {
        return 0.0;
    }
    let bvh = Bvh::build(mesh.tris.len(), |t| math::bounds(&mesh.tri_positions(t)));
    let stride = (mesh.points.len() / 20_000).max(1);
    let mut worst = 0.0f32;
    for point in mesh.points.iter().step_by(stride) {
        let image = plane.reflect(*point);
        let nearest = bvh.nearest(image, |t| {
            let [a, b, c] = mesh.tri_positions(t as usize);
            math::distance(image, math::closest_on_triangle(image, a, b, c))
        });
        if let Some((_, distance)) = nearest {
            worst = worst.max(distance);
        }
    }
    worst
}

fn uv_key(uv: V2) -> [u32; 2] {
    uv.map(|c| (c + 0.0).to_bits())
}

/// UV islands of `mesh` (wedges connected through triangles): the island of every
/// wedge ([`NONE`] for unused wedges) and their number.
fn islands(mesh: &WorkMesh) -> (Vec<u32>, usize) {
    let mut parent: Vec<u32> = (0..mesh.wedge_point.len() as u32).collect();
    fn find(parent: &mut [u32], mut w: u32) -> u32 {
        while parent[w as usize] != w {
            parent[w as usize] = parent[parent[w as usize] as usize];
            w = parent[w as usize];
        }
        w
    }
    let mut used = vec![false; mesh.wedge_point.len()];
    for wedges in &mesh.tris {
        let root = find(&mut parent, wedges[0]);
        for w in wedges {
            used[*w as usize] = true;
            let other = find(&mut parent, *w);
            parent[other as usize] = root;
        }
    }
    let mut ids: HashMap<u32, u32> = HashMap::new();
    let island = (0..mesh.wedge_point.len() as u32)
        .map(|w| {
            if !used[w as usize] {
                return NONE;
            }
            let root = find(&mut parent, w);
            let next = ids.len() as u32;
            *ids.entry(root).or_insert(next)
        })
        .collect();
    (island, ids.len())
}

/// Where one island and its mirrored copy go in the new UV map.
#[derive(Clone, Copy)]
struct Placement {
    /// Rotation (cos, sin) and translation that turn the island into its box.
    rotation: [f64; 2],
    translation: [f64; 2],
    width: f64,
    original: [f64; 2],
    copy: [f64; 2],
}

/// The UV layout of a mirrored mesh: every island of the half and a mirrored copy of
/// it, packed into the unit square with a common scale.
pub struct Layout {
    placements: Vec<Placement>,
    scale: f64,
    /// Island of every UV coordinate of the mesh the layout was made from. The reduced
    /// mesh only uses UVs of that mesh, which is how its wedges find their island.
    island_of: HashMap<[u32; 2], u32>,
}

impl Layout {
    /// Lays out the islands of `half` and their copies. `padding` is the distance
    /// between islands in UV units.
    pub fn new(half: &WorkMesh, padding: f32) -> Self {
        let (island, count) = islands(half);
        let mut members: Vec<Vec<u32>> = vec![Vec::new(); count];
        let mut island_of = HashMap::with_capacity(half.wedge_point.len());
        for (wedge, id) in island.iter().enumerate() {
            if *id != NONE {
                members[*id as usize].push(wedge as u32);
                island_of.insert(uv_key(half.wedge_uv[wedge]), *id);
            }
        }
        let mut placements = Vec::with_capacity(count);
        let mut sizes = Vec::with_capacity(count * 2);
        for wedges in &members {
            let source: Vec<[f64; 2]> = wedges
                .iter()
                .map(|w| half.wedge_uv[*w as usize].map(f64::from))
                .collect();
            let mut fitted = source.clone();
            let size = pack::fit_to_box(&mut fitted);
            // `fit_to_box` turns and moves but never mirrors or scales; the turn is
            // read back from the two points that are furthest apart.
            let far = (0..source.len())
                .max_by(|a, b| {
                    let d = |i: usize| {
                        (source[i][0] - source[0][0]).powi(2)
                            + (source[i][1] - source[0][1]).powi(2)
                    };
                    d(*a).total_cmp(&d(*b))
                })
                .unwrap_or(0);
            let before = [source[far][0] - source[0][0], source[far][1] - source[0][1]];
            let after = [fitted[far][0] - fitted[0][0], fitted[far][1] - fitted[0][1]];
            let length = before[0] * before[0] + before[1] * before[1];
            let rotation = if length > 0.0 {
                [
                    (before[0] * after[0] + before[1] * after[1]) / length,
                    (before[0] * after[1] - before[1] * after[0]) / length,
                ]
            } else {
                [1.0, 0.0]
            };
            let turned = [
                source[0][0] * rotation[0] - source[0][1] * rotation[1],
                source[0][0] * rotation[1] + source[0][1] * rotation[0],
            ];
            placements.push(Placement {
                rotation,
                translation: [fitted[0][0] - turned[0], fitted[0][1] - turned[1]],
                width: size[0],
                original: [0.0; 2],
                copy: [0.0; 2],
            });
            sizes.push(size);
            sizes.push(size);
        }
        let packing = pack::pack(&sizes, f64::from(padding.max(0.0)));
        for (index, placement) in placements.iter_mut().enumerate() {
            placement.original = packing.offsets[index * 2];
            placement.copy = packing.offsets[index * 2 + 1];
        }
        Self {
            placements,
            scale: packing.scale,
            island_of,
        }
    }

    pub fn islands(&self) -> usize {
        self.placements.len() * 2
    }

    /// The new UV of `uv` in island `island`, for the kept half or its mirror image.
    fn place(&self, island: u32, uv: V2, mirrored: bool) -> V2 {
        let p = &self.placements[island as usize];
        let (u, v) = (f64::from(uv[0]), f64::from(uv[1]));
        let mut x = u * p.rotation[0] - v * p.rotation[1] + p.translation[0];
        let y = u * p.rotation[1] + v * p.rotation[0] + p.translation[1];
        // The image has the opposite winding in space; mirroring its island keeps the
        // orientation of its UV triangles like that of every other triangle.
        let offset = if mirrored {
            x = p.width - x;
            p.copy
        } else {
            p.original
        };
        [
            (x * self.scale + offset[0]) as f32,
            (y * self.scale + offset[1]) as f32,
        ]
    }
}

/// `half` (a mesh cut by [`half`], or its reduction) together with its mirror image,
/// welded along the plane, with the UVs of `layout`. Normals are recomputed, smooth
/// across the plane. `None` if a wedge of the mesh has UVs the layout does not know.
pub fn unfold(half: &WorkMesh, plane: &MirrorPlane, layout: Option<&Layout>) -> Option<WorkMesh> {
    let (island, count) = islands(half);
    // Island of the layout for every island of this mesh.
    let mut target = vec![NONE; count];
    if let Some(layout) = layout {
        for (wedge, id) in island.iter().enumerate() {
            if *id != NONE && target[*id as usize] == NONE {
                if let Some(found) = layout.island_of.get(&uv_key(half.wedge_uv[wedge])) {
                    target[*id as usize] = *found;
                }
            }
        }
        if target.contains(&NONE) {
            return None;
        }
    }

    let points = half.points.len();
    let wedges = half.wedge_point.len();
    let mut out = WorkMesh {
        name: half.name.clone(),
        has_uv: half.has_uv,
        points: half.points.clone(),
        ..WorkMesh::default()
    };
    // Points on the plane are their own image: that is the weld.
    let image_point: Vec<u32> = (0..points)
        .map(|index| {
            let position = half.points[index];
            if plane.on_plane(position) {
                index as u32
            } else {
                out.points.push(plane.reflect(position));
                (out.points.len() - 1) as u32
            }
        })
        .collect();
    for mirrored in [false, true] {
        for wedge in 0..wedges {
            let point = half.wedge_point[wedge];
            let mut normal = half.wedge_normal[wedge];
            if plane.on_plane(half.points[point as usize]) {
                // Both sides share one normal there, lying in the plane.
                normal[plane.axis] = 0.0;
                normal = math::normalize(normal);
            } else if mirrored {
                normal[plane.axis] = -normal[plane.axis];
            }
            out.wedge_point.push(if mirrored {
                image_point[point as usize]
            } else {
                point
            });
            out.wedge_normal.push(normal);
            out.wedge_uv.push(match (layout, island[wedge]) {
                (Some(layout), id) if id != NONE => {
                    layout.place(target[id as usize], half.wedge_uv[wedge], mirrored)
                }
                _ => half.wedge_uv[wedge],
            });
        }
    }
    for (tri, corners) in half.tris.iter().enumerate() {
        // A triangle in the plane would coincide with its image.
        if corners
            .iter()
            .all(|w| plane.on_plane(half.points[half.wedge_point[*w as usize] as usize]))
        {
            continue;
        }
        out.tris.push(*corners);
        out.tri_material.push(half.tri_material[tri]);
        // The image is seen from the other side: reversed winding.
        let offset = wedges as u32;
        out.tris.push([
            corners[0] + offset,
            corners[2] + offset,
            corners[1] + offset,
        ]);
        out.tri_material.push(half.tri_material[tri]);
    }
    crate::simplify::recompute_normals(&mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{shapes, BORDER, NONMANIFOLD, SEAM};
    use crate::simplify::{self, Settings};
    use crate::validate;

    fn plane(axis: usize, offset: f32) -> MirrorPlane {
        MirrorPlane {
            axis,
            offset,
            positive: true,
            snap: 1e-5,
            crumbs: 2e-3,
        }
    }

    /// A bumpy closed sphere with UVs, symmetric about Z: unwrapped as a whole.
    fn unwrapped_sphere() -> WorkMesh {
        let mesh = shapes::sphere(24, 32, 0.0);
        let settings = crate::uvgen::UvSettings::default();
        crate::uvgen::generate(&mesh, &[], &settings, &mut |_, _| true)
            .expect("uvs")
            .mesh
    }

    #[test]
    fn half_ends_exactly_on_the_plane() {
        let mesh = unwrapped_sphere();
        // Off the middle, so the plane crosses triangles instead of following edges.
        let plane = plane(2, 0.13);
        let half = half(&mesh, &plane).expect("cut");
        assert!(half.points.iter().all(|p| p[2] >= 0.13));
        let borders: Vec<_> = half
            .feature_edges(false)
            .into_iter()
            .filter(|e| e.kind & BORDER != 0)
            .collect();
        assert!(!borders.is_empty());
        for edge in &borders {
            assert_eq!(half.points[edge.a as usize][2], 0.13);
            assert_eq!(half.points[edge.b as usize][2], 0.13);
        }
        // The cut is one closed line: every border point has two border edges.
        let mut degree: HashMap<u32, u32> = HashMap::new();
        for edge in &borders {
            *degree.entry(edge.a).or_default() += 1;
            *degree.entry(edge.b).or_default() += 1;
        }
        assert!(degree.values().all(|d| *d == 2));
        // Interpolated UVs stay inside the islands: no new flips, same orientation.
        assert_eq!(validate::uv_state(&half).flipped, 0);
        // A plane beside the mesh cuts nothing, on either side.
        assert!(super::half(&mesh, &super::tests::plane(2, 1.5)).is_none());
        assert!(super::half(&mesh, &super::tests::plane(0, -1.5)).is_none());
    }

    #[test]
    fn unfolded_mesh_is_closed_symmetric_and_has_its_own_uvs() {
        let mesh = unwrapped_sphere();
        let plane = plane(2, 0.0);
        let half = half(&mesh, &plane).expect("cut");
        let layout = Layout::new(&half, 4.0 / 2048.0);
        let full = unfold(&half, &plane, Some(&layout)).expect("layout fits");

        assert_eq!(full.tris.len(), half.tris.len() * 2);
        // Welded: no open and no non-manifold edge, the plane line is a UV seam.
        let features = full.feature_edges(false);
        assert!(features
            .iter()
            .all(|e| e.kind & (BORDER | NONMANIFOLD) == 0));
        assert!(features.iter().any(|e| e.kind & SEAM != 0
            && full.points[e.a as usize][2] == 0.0
            && full.points[e.b as usize][2] == 0.0));
        // Every point has its mirror image, exactly.
        let key = |p: V3| p.map(|c| (c + 0.0).to_bits());
        let all: std::collections::HashSet<_> = full.points.iter().map(|p| key(*p)).collect();
        assert!(full
            .points
            .iter()
            .all(|p| all.contains(&key([p[0], p[1], -p[2]]))));
        // Winding: every face normal points away from the center of the sphere.
        for tri in 0..full.tris.len() {
            let [a, b, c] = full.tri_positions(tri);
            let normal = math::tri_normal(a, b, c);
            let center = math::scale(math::add(math::add(a, b), c), 1.0 / 3.0);
            assert!(math::dot(normal, center) > 0.0);
        }
        // Normals: outward everywhere, and without a component across the plane on it.
        for (wedge, normal) in full.wedge_normal.iter().enumerate() {
            let position = full.points[full.wedge_point[wedge] as usize];
            assert!(math::dot(*normal, math::normalize(position)) > 0.9);
            if position[2] == 0.0 {
                assert!(normal[2].abs() < 1e-6);
            }
        }
        // UVs: twice the islands, none mirrored, all inside 0..1, none overlapping.
        let state = validate::uv_state(&full);
        assert_eq!(state.islands, layout.islands());
        assert_eq!(state.islands, validate::uv_state(&half).islands * 2);
        assert_eq!((state.flipped, state.out_of_range), (0, 0));
        let (island, count) = islands(&full);
        let mut boxes = vec![([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]); count];
        for (wedge, id) in island.iter().enumerate() {
            let (min, max) = &mut boxes[*id as usize];
            for k in 0..2 {
                min[k] = min[k].min(full.wedge_uv[wedge][k]);
                max[k] = max[k].max(full.wedge_uv[wedge][k]);
            }
        }
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart = (0..2).any(|k| a.1[k] < b.0[k] || b.1[k] < a.0[k]);
                assert!(apart, "islands overlap: {a:?} {b:?}");
            }
        }
        // The layout keeps the size of the UV triangles relative to each other.
        let area = |mesh: &WorkMesh, tri: usize| {
            let [a, b, c] = mesh.tris[tri].map(|w| mesh.wedge_uv[w as usize]);
            math::uv_area(a, b, c).abs()
        };
        let ratio = area(&full, 0) / area(&half, 0);
        for tri in (0..half.tris.len()).step_by(37) {
            // Kept triangle and its image follow each other in the unfolded mesh.
            for copy in 0..2 {
                let got = area(&full, tri * 2 + copy) / area(&half, tri);
                assert!((got / ratio - 1.0).abs() < 1e-2, "{got} vs {ratio}");
            }
        }
    }

    #[test]
    fn reduced_half_unfolds_with_the_layout_of_the_highpoly() {
        let mesh = unwrapped_sphere();
        let plane = plane(2, 0.0);
        let half = half(&mesh, &plane).expect("cut");
        let settings = Settings {
            max_error: 1.0,
            // This test is about the mirror, not about how far borders may move.
            uv_border_tolerance: 10.0,
            ..Settings::default()
        };
        let low = simplify::simplify(&half, &settings, &[100], &mut |_| true)
            .expect("not cancelled")
            .remove(0)
            .mesh;
        // The cut stays on the plane while it is thinned out.
        for edge in low.feature_edges(false) {
            if edge.kind & BORDER != 0 {
                assert_eq!(low.points[edge.a as usize][2], 0.0);
                assert_eq!(low.points[edge.b as usize][2], 0.0);
            }
        }
        let layout = Layout::new(&half, 4.0 / 2048.0);
        let before = unfold(&half, &plane, Some(&layout)).expect("layout");
        let after = unfold(&low, &plane, Some(&layout)).expect("layout");
        assert_eq!(after.tris.len(), low.tris.len() * 2);
        assert!(after.tris.len() <= 208);
        // Still a subset of the highpoly's UVs, in the new layout.
        let source = simplify::uv_set(&before);
        assert!(simplify::uv_set(&after).is_subset(&source));
        let validation = validate::compare(&before, &after);
        assert!(
            validation.problems().is_empty(),
            "{:?}",
            validation.problems()
        );
        assert_eq!(validation.open_edges_after, 0);
        assert_eq!(validation.uv_after.islands, layout.islands());
        // A mesh from somewhere else does not fit the layout.
        let mut foreign = low.clone();
        for uv in &mut foreign.wedge_uv {
            uv[0] += 0.123;
        }
        assert!(unfold(&foreign, &plane, Some(&layout)).is_none());
    }

    /// The usual way: "Seam auf der Spiegelebene" first, then the mirror. The seam
    /// follows the plane only up to the snapping of the cut; the mirror must take it
    /// as the plane line and not leave crumbs of the other side's island.
    #[test]
    fn a_seam_on_the_plane_becomes_the_cut() {
        let source = shapes::sphere(24, 31, 0.0);
        let section =
            crate::paint::plane_section(&source, 0, &crate::paint::Plane::axis(2, 0.0), 0.01);
        let strokes: Vec<_> = section
            .into_iter()
            .map(|points| std::sync::Arc::new(crate::paint::Stroke { points }))
            .collect();
        let (cut_mesh, baked) = crate::cut::cut(&source, 0, &strokes, 0.02);
        // The odd segment count puts no vertex on the plane; some seam vertices are
        // vertices of the source next to it.
        let off_plane = baked
            .edges
            .iter()
            .flat_map(|(a, b)| [*a, *b])
            .map(|p| cut_mesh.points[p as usize][2].abs())
            .fold(0.0, f32::max);
        let settings = crate::uvgen::UvSettings {
            auto_complete: false,
            max_distortion: 6.0,
            ..crate::uvgen::UvSettings::default()
        };
        let mesh = crate::uvgen::generate(&cut_mesh, &baked.edges, &settings, &mut |_, _| true)
            .expect("two hemispheres")
            .mesh;
        assert_eq!(validate::uv_state(&mesh).islands, 2);

        let plane = MirrorPlane {
            snap: 1e-6,
            ..plane(2, 0.0)
        };
        let half = half(&mesh, &plane).expect("cut");
        assert_eq!(
            validate::uv_state(&half).islands,
            1,
            "off plane {off_plane}"
        );
        let layout = Layout::new(&half, 4.0 / 2048.0);
        let full = unfold(&half, &plane, Some(&layout)).expect("layout");
        assert_eq!(validate::uv_state(&full).islands, 2);
        assert!(full
            .feature_edges(false)
            .iter()
            .all(|e| e.kind & (BORDER | NONMANIFOLD) == 0));
    }

    #[test]
    fn asymmetry_is_measured_in_scene_units() {
        let mesh = shapes::sphere(24, 32, 0.0);
        assert!(asymmetry(&mesh, &plane(2, 0.0)) < 1e-3);
        // The same sphere, mirrored about a plane 0.1 off its middle: 0.2 apart.
        let off = asymmetry(&mesh, &plane(2, 0.1));
        assert!((off - 0.2).abs() < 0.02, "{off}");
        // A bump on one side only.
        let mut bumped = mesh.clone();
        for p in &mut bumped.points {
            if p[2] > 0.9 {
                p[2] += 0.3;
            }
        }
        let bump = asymmetry(&bumped, &plane(2, 0.0));
        assert!((bump - 0.3).abs() < 0.05, "{bump}");
    }
}
