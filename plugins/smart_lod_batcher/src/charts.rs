//! From seam edges to UV charts.
//!
//! A chart is a set of triangles connected across edges that are not cut. Cuts are the
//! user's seam edges, open borders and — only where a chart cannot be flattened and the
//! user allowed it — additional automatic cuts between regions of similar orientation.

use std::collections::{HashMap, HashSet};

use crate::math::{self, V3};
use crate::mesh::{WorkMesh, NONE};

/// Per-triangle data shared by all chart operations.
pub struct Topology {
    pub neighbors: Vec<[u32; 3]>,
    /// Bit `i` set = edge `i` of the triangle is a user seam.
    pub seam: Vec<u8>,
    pub normals: Vec<V3>,
    pub areas: Vec<f32>,
}

pub fn edge_key(a: u32, b: u32) -> u64 {
    (u64::from(a.min(b)) << 32) | u64::from(a.max(b))
}

impl Topology {
    /// `seam_edges` are pairs of point ids.
    pub fn new(mesh: &WorkMesh, seam_edges: &[(u32, u32)]) -> Self {
        let neighbors = mesh.tri_neighbors();
        let mut seam = vec![0u8; mesh.tris.len()];
        if !seam_edges.is_empty() {
            let keys: HashSet<u64> = seam_edges.iter().map(|&(a, b)| edge_key(a, b)).collect();
            for (tri, bits) in seam.iter_mut().enumerate() {
                let p = mesh.tri_points(tri);
                for i in 0..3 {
                    if keys.contains(&edge_key(p[i], p[(i + 1) % 3])) {
                        *bits |= 1 << i;
                    }
                }
            }
        }
        let mut normals = Vec::with_capacity(mesh.tris.len());
        let mut areas = Vec::with_capacity(mesh.tris.len());
        for tri in 0..mesh.tris.len() {
            let [a, b, c] = mesh.tri_positions(tri);
            let normal = math::tri_normal(a, b, c);
            areas.push(0.5 * math::length(normal));
            normals.push(math::normalize(normal));
        }
        Self {
            neighbors,
            seam,
            normals,
            areas,
        }
    }

    /// The triangle across edge `i` of `tri` if that edge is not cut, given the current
    /// chart labels.
    #[inline]
    pub fn across(&self, labels: &[u32], tri: u32, i: usize) -> Option<u32> {
        let neighbor = self.neighbors[tri as usize][i];
        if neighbor == NONE
            || self.seam[tri as usize] & (1 << i) != 0
            || labels[neighbor as usize] != labels[tri as usize]
        {
            None
        } else {
            Some(neighbor)
        }
    }
}

/// Labels connected components of triangles; `connected(tri, edge, neighbor)` decides
/// whether an edge joins. Returns the triangles of each component.
pub fn components(
    tris: &[u32],
    labels: &mut [u32],
    first_label: u32,
    neighbors: &[[u32; 3]],
    connected: impl Fn(u32, usize, u32) -> bool,
) -> Vec<Vec<u32>> {
    for &tri in tris {
        labels[tri as usize] = NONE;
    }
    let mut out: Vec<Vec<u32>> = Vec::new();
    let mut stack = Vec::new();
    for &seed in tris {
        if labels[seed as usize] != NONE {
            continue;
        }
        let label = first_label + out.len() as u32;
        let mut members = Vec::new();
        labels[seed as usize] = label;
        stack.push(seed);
        while let Some(tri) = stack.pop() {
            members.push(tri);
            for i in 0..3 {
                let neighbor = neighbors[tri as usize][i];
                if neighbor != NONE
                    && labels[neighbor as usize] == NONE
                    && connected(tri, i, neighbor)
                {
                    labels[neighbor as usize] = label;
                    stack.push(neighbor);
                }
            }
        }
        out.push(members);
    }
    out
}

/// Charts as the user's seams and the open borders define them. Islands smaller than
/// `min_tris` are merged into the neighbor they share the longest border with (their
/// seam edges are dropped) — crossing strokes must not leave confetti behind.
pub fn user_charts(
    mesh: &WorkMesh,
    topology: &mut Topology,
    labels: &mut Vec<u32>,
    min_tris: usize,
) -> Vec<Vec<u32>> {
    // Triangles with a repeated point have no surface and no neighbors; they stay
    // without a chart instead of becoming one-triangle islands.
    let all: Vec<u32> = (0..mesh.tris.len() as u32)
        .filter(|&t| {
            let p = mesh.tri_points(t as usize);
            p[0] != p[1] && p[1] != p[2] && p[2] != p[0]
        })
        .collect();
    labels.clear();
    labels.resize(mesh.tris.len(), NONE);
    let seam = &topology.seam;
    let mut charts = components(&all, labels, 0, &topology.neighbors, |tri, i, _| {
        seam[tri as usize] & (1 << i) == 0
    });
    if !charts.iter().any(|c| c.len() < min_tris) {
        return charts;
    }

    // Smallest first, so a cluster of tiny islands ends up in one real chart.
    let mut order: Vec<usize> = (0..charts.len()).collect();
    order.sort_by_key(|&c| charts[c].len());
    let mut merged_into: Vec<u32> = (0..charts.len() as u32).collect();
    fn root(merged_into: &[u32], mut c: u32) -> u32 {
        while merged_into[c as usize] != c {
            c = merged_into[c as usize];
        }
        c
    }
    for chart in order {
        if charts[chart].len() >= min_tris {
            break;
        }
        let mut border: HashMap<u32, f32> = HashMap::new();
        for &tri in &charts[chart] {
            let p = mesh.tri_positions(tri as usize);
            for i in 0..3 {
                let neighbor = topology.neighbors[tri as usize][i];
                if neighbor == NONE {
                    continue;
                }
                let other = root(&merged_into, labels[neighbor as usize]);
                if other != chart as u32 {
                    *border.entry(other).or_default() += math::distance(p[i], p[(i + 1) % 3]);
                }
            }
        }
        let Some((&target, _)) = border.iter().max_by(|a, b| a.1.total_cmp(b.1)) else {
            continue;
        };
        merged_into[chart] = target;
        let moved = std::mem::take(&mut charts[chart]);
        charts[target as usize].extend(moved);
    }
    // A seam between two islands that are now one chart would only be a dart nobody
    // asked for; darts inside an untouched chart stay.
    let roots: Vec<u32> = (0..merged_into.len() as u32)
        .map(|c| root(&merged_into, c))
        .collect();
    for tri in 0..mesh.tris.len() {
        let own = labels[tri];
        if own == NONE {
            continue;
        }
        for i in 0..3 {
            let neighbor = topology.neighbors[tri][i];
            if neighbor == NONE || topology.seam[tri] & (1 << i) == 0 {
                continue;
            }
            let other = labels[neighbor as usize];
            if own != other && roots[own as usize] == roots[other as usize] {
                topology.seam[tri] &= !(1 << i);
            }
        }
    }
    charts.retain(|c| !c.is_empty());
    // Relabel densely so labels index `charts`.
    for (index, chart) in charts.iter().enumerate() {
        for &tri in chart {
            labels[tri as usize] = index as u32;
        }
    }
    charts
}

/// Picks projection directions so that every triangle of `tris` is within the cone
/// (`cos_limit`) of at least one of them. Greedy, as in Blender's Smart UV Project:
/// start at the largest face, then keep adding the face that is worst covered.
pub fn choose_axes(tris: &[u32], topology: &Topology, cos_limit: f32) -> Vec<V3> {
    const MAX_AXES: usize = 64;
    let half_cos = ((1.0 + cos_limit) * 0.5).sqrt();
    let mut covered = vec![-1.0f32; tris.len()];
    let Some(&largest) = tris
        .iter()
        .max_by(|a, b| topology.areas[**a as usize].total_cmp(&topology.areas[**b as usize]))
    else {
        return Vec::new();
    };
    let mut direction = topology.normals[largest as usize];
    let mut axes = Vec::new();
    loop {
        let mut sum = [0.0f32; 3];
        for &tri in tris {
            let normal = topology.normals[tri as usize];
            if math::dot(normal, direction) >= half_cos {
                sum = math::add(sum, math::scale(normal, topology.areas[tri as usize]));
            }
        }
        let axis = if math::length(sum) > 0.0 {
            math::normalize(sum)
        } else {
            direction
        };
        axes.push(axis);

        let mut worst = None;
        let mut worst_dot = cos_limit;
        for (k, &tri) in tris.iter().enumerate() {
            let normal = topology.normals[tri as usize];
            covered[k] = covered[k].max(math::dot(normal, axis));
            // Zero-area triangles have no direction and can never be covered.
            if covered[k] < worst_dot && topology.areas[tri as usize] > 0.0 {
                worst_dot = covered[k];
                worst = Some(tri);
            }
        }
        match worst {
            Some(tri) if axes.len() < MAX_AXES => direction = topology.normals[tri as usize],
            _ => return axes,
        }
    }
}

/// A chart produced by [`auto_split`]: its triangles and the direction it faces.
pub struct SplitChart {
    pub tris: Vec<u32>,
    pub axis: V3,
}

/// Splits one chart into regions that each face one direction within the cone, so each
/// can be flattened by projection without flipping. `scratch` is a per-triangle buffer
/// of the mesh's size. The new charts get labels from `labels_next` on.
pub fn auto_split(
    mesh: &WorkMesh,
    topology: &Topology,
    labels: &mut [u32],
    labels_next: &mut u32,
    tris: &[u32],
    cos_limit: f32,
    scratch: &mut [u32],
) -> Vec<SplitChart> {
    let axes = choose_axes(tris, topology, cos_limit);
    if axes.is_empty() {
        return Vec::new();
    }
    let chart_label = labels[tris[0] as usize];
    for &tri in tris {
        let normal = topology.normals[tri as usize];
        let mut best = 0;
        let mut best_dot = f32::NEG_INFINITY;
        for (k, axis) in axes.iter().enumerate() {
            let d = math::dot(normal, *axis);
            if d > best_dot {
                best_dot = d;
                best = k;
            }
        }
        scratch[tri as usize] = best as u32;
    }

    // Components of equal axis inside the chart. Labels are temporarily local.
    let seam = &topology.seam;
    let axis_of = &*scratch;
    let mut region_of: HashMap<u32, u32> = HashMap::with_capacity(tris.len());
    let mut regions: Vec<Vec<u32>> = Vec::new();
    let mut stack = Vec::new();
    for &seed in tris {
        if region_of.contains_key(&seed) {
            continue;
        }
        let region = regions.len() as u32;
        let mut members = Vec::new();
        region_of.insert(seed, region);
        stack.push(seed);
        while let Some(tri) = stack.pop() {
            members.push(tri);
            for i in 0..3 {
                let neighbor = topology.neighbors[tri as usize][i];
                if neighbor == NONE
                    || seam[tri as usize] & (1 << i) != 0
                    || labels[neighbor as usize] != chart_label
                    || axis_of[neighbor as usize] != axis_of[tri as usize]
                    || region_of.contains_key(&neighbor)
                {
                    continue;
                }
                region_of.insert(neighbor, region);
                stack.push(neighbor);
            }
        }
        regions.push(members);
    }

    // Merge slivers into the neighbor with the longest common border, as long as every
    // triangle still faces that neighbor's axis (strictly less than 90°, so projection
    // stays free of flips).
    let total_area: f32 = tris.iter().map(|&t| topology.areas[t as usize]).sum();
    let area_of =
        |members: &[u32]| -> f32 { members.iter().map(|&t| topology.areas[t as usize]).sum() };
    let mut region_axis: Vec<u32> = regions.iter().map(|r| axis_of[r[0] as usize]).collect();
    let mut parent: Vec<u32> = (0..regions.len() as u32).collect();
    fn find(parent: &mut [u32], mut r: u32) -> u32 {
        while parent[r as usize] != r {
            parent[r as usize] = parent[parent[r as usize] as usize];
            r = parent[r as usize];
        }
        r
    }
    let mut order: Vec<usize> = (0..regions.len()).collect();
    order.sort_by(|&a, &b| area_of(&regions[a]).total_cmp(&area_of(&regions[b])));
    let loose_cos = 10f32.to_radians().sin();
    for region in order {
        let small = regions[region].len() < 12 || area_of(&regions[region]) < total_area * 0.002;
        if !small || regions.len() == 1 {
            continue;
        }
        let mut border: HashMap<u32, f32> = HashMap::new();
        for &tri in &regions[region] {
            let p = mesh.tri_positions(tri as usize);
            for i in 0..3 {
                let neighbor = topology.neighbors[tri as usize][i];
                if neighbor == NONE
                    || seam[tri as usize] & (1 << i) != 0
                    || labels[neighbor as usize] != chart_label
                {
                    continue;
                }
                let other = find(&mut parent, region_of[&neighbor]);
                if other != region as u32 {
                    *border.entry(other).or_default() += math::distance(p[i], p[(i + 1) % 3]);
                }
            }
        }
        let mut candidates: Vec<(u32, f32)> = border.into_iter().collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (target, _) in candidates {
            let axis = axes[region_axis[target as usize] as usize];
            let fits = regions[region]
                .iter()
                .all(|&t| math::dot(topology.normals[t as usize], axis) > loose_cos);
            if fits {
                parent[region] = target;
                let moved = std::mem::take(&mut regions[region]);
                regions[target as usize].extend(moved);
                region_axis[region] = region_axis[target as usize];
                break;
            }
        }
    }

    let mut out = Vec::new();
    for (region, members) in regions.into_iter().enumerate() {
        if members.is_empty() {
            continue;
        }
        let label = *labels_next;
        *labels_next += 1;
        for &tri in &members {
            labels[tri as usize] = label;
        }
        out.push(SplitChart {
            tris: members,
            axis: axes[region_axis[region] as usize],
        });
    }
    out
}

/// Cuts a chart in two halves across its longest extent and returns the connected
/// pieces, each with a fresh label. The last resort for a chart whose flattening
/// overlaps itself although all its faces look the same way (a surface wound around
/// a hole): halving always ends, a single triangle cannot overlap itself.
pub fn bisect(
    mesh: &WorkMesh,
    topology: &Topology,
    labels: &mut [u32],
    labels_next: &mut u32,
    tris: &[u32],
) -> Vec<Vec<u32>> {
    if tris.len() < 2 {
        return vec![tris.to_vec()];
    }
    let centers: Vec<V3> = tris
        .iter()
        .map(|&t| {
            let [a, b, c] = mesh.tri_positions(t as usize);
            math::scale(math::add(math::add(a, b), c), 1.0 / 3.0)
        })
        .collect();
    let (min, max) = math::bounds(&centers);
    let extent = math::sub(max, min);
    let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
        0
    } else if extent[1] >= extent[2] {
        1
    } else {
        2
    };
    let mut order: Vec<usize> = (0..tris.len()).collect();
    order.sort_by(|&a, &b| centers[a][axis].total_cmp(&centers[b][axis]));
    let half = tris.len() / 2;
    let (low, high) = (*labels_next, *labels_next + 1);
    *labels_next += 2;
    for (rank, &index) in order.iter().enumerate() {
        labels[tris[index] as usize] = if rank < half { low } else { high };
    }

    // Each half may fall apart into several connected pieces.
    let mut pieces: Vec<Vec<u32>> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::with_capacity(tris.len());
    let mut stack = Vec::new();
    for &seed in tris {
        if !seen.insert(seed) {
            continue;
        }
        let mut members = Vec::new();
        stack.push(seed);
        while let Some(tri) = stack.pop() {
            members.push(tri);
            for i in 0..3 {
                if let Some(neighbor) = topology.across(labels, tri, i) {
                    if seen.insert(neighbor) {
                        stack.push(neighbor);
                    }
                }
            }
        }
        pieces.push(members);
    }
    for piece in &pieces {
        let label = *labels_next;
        *labels_next += 1;
        for &tri in piece {
            labels[tri as usize] = label;
        }
    }
    pieces
}

/// A chart as its own small mesh: vertices are split along cuts (also along seams that
/// end inside the chart), so the triangles form the surface that gets flattened.
pub struct Chart {
    /// Triangle ids in the source mesh.
    pub tris: Vec<u32>,
    /// Local vertex ids, parallel to `tris`.
    pub local_tris: Vec<[u32; 3]>,
    /// Point of the source mesh for every local vertex.
    pub vert_point: Vec<u32>,
    /// Number of cut edges (borders of the flattened surface).
    pub boundary_edges: usize,
}

/// Builds the local mesh of the chart `tris` (all with the same label). `local_index` is
/// a per-triangle scratch buffer of the mesh's size.
pub fn build_chart(
    mesh: &WorkMesh,
    topology: &Topology,
    labels: &[u32],
    tris: Vec<u32>,
    local_index: &mut [u32],
) -> Chart {
    for (local, &tri) in tris.iter().enumerate() {
        local_index[tri as usize] = local as u32;
    }
    // Union-find over corners: corners of one point that are connected through uncut
    // edges belong to the same local vertex.
    let mut parent: Vec<u32> = (0..(tris.len() * 3) as u32).collect();
    fn find(parent: &mut [u32], mut c: u32) -> u32 {
        while parent[c as usize] != c {
            parent[c as usize] = parent[parent[c as usize] as usize];
            c = parent[c as usize];
        }
        c
    }
    let mut boundary_edges = 0;
    for (local, &tri) in tris.iter().enumerate() {
        let points = mesh.tri_points(tri as usize);
        for i in 0..3 {
            let Some(neighbor) = topology.across(labels, tri, i) else {
                boundary_edges += 1;
                continue;
            };
            if neighbor < tri {
                continue;
            }
            let other_points = mesh.tri_points(neighbor as usize);
            let other_local = local_index[neighbor as usize] as usize;
            for point in [points[i], points[(i + 1) % 3]] {
                let here = points.iter().position(|&p| p == point);
                let there = other_points.iter().position(|&p| p == point);
                if let (Some(here), Some(there)) = (here, there) {
                    let a = find(&mut parent, (local * 3 + here) as u32);
                    let b = find(&mut parent, (other_local * 3 + there) as u32);
                    if a != b {
                        parent[a as usize] = b;
                    }
                }
            }
        }
    }

    let mut vertex_of_root = vec![NONE; tris.len() * 3];
    let mut vert_point = Vec::new();
    let mut local_tris = Vec::with_capacity(tris.len());
    for (local, &tri) in tris.iter().enumerate() {
        let points = mesh.tri_points(tri as usize);
        let mut verts = [0u32; 3];
        for i in 0..3 {
            let root = find(&mut parent, (local * 3 + i) as u32) as usize;
            if vertex_of_root[root] == NONE {
                vertex_of_root[root] = vert_point.len() as u32;
                vert_point.push(points[i]);
            }
            verts[i] = vertex_of_root[root];
        }
        local_tris.push(verts);
    }
    Chart {
        tris,
        local_tris,
        vert_point,
        boundary_edges,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;

    #[test]
    fn closed_sphere_is_one_chart_without_border() {
        let mesh = shapes::sphere(12, 16, 0.0);
        let mut topology = Topology::new(&mesh, &[]);
        let mut labels = Vec::new();
        let charts = user_charts(&mesh, &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 1);
        let mut scratch = vec![0; mesh.tris.len()];
        let chart = build_chart(&mesh, &topology, &labels, charts[0].clone(), &mut scratch);
        assert_eq!(chart.boundary_edges, 0);
        assert_eq!(chart.vert_point.len(), mesh.points.len());
    }

    #[test]
    fn seam_loop_splits_the_sphere_in_two() {
        let (rings, segments) = (12, 16);
        let mesh = shapes::sphere(rings, segments, 0.0);
        // The equator ring: points 1 + (rings/2 - 1) * segments ..
        let first = 1 + (rings as u32 / 2 - 1) * segments as u32;
        let seams: Vec<(u32, u32)> = (0..segments as u32)
            .map(|s| (first + s, first + (s + 1) % segments as u32))
            .collect();
        let mut topology = Topology::new(&mesh, &seams);
        let mut labels = Vec::new();
        let charts = user_charts(&mesh, &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 2);
        let mut scratch = vec![0; mesh.tris.len()];
        for tris in charts {
            let chart = build_chart(&mesh, &topology, &labels, tris, &mut scratch);
            assert_eq!(chart.boundary_edges, segments);
        }
    }

    #[test]
    fn open_seam_becomes_a_dart_with_split_vertices() {
        let mesh = shapes::grid(8, |_, _| 0.0, false);
        // A cut along the middle row from x = 2 to x = 6: both ends inside the grid.
        let row = 9u32;
        let seams: Vec<(u32, u32)> = (2..6).map(|x| (4 * row + x, 4 * row + x + 1)).collect();
        let mut topology = Topology::new(&mesh, &seams);
        let mut labels = Vec::new();
        let charts = user_charts(&mesh, &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 1);
        let mut scratch = vec![0; mesh.tris.len()];
        let chart = build_chart(&mesh, &topology, &labels, charts[0].clone(), &mut scratch);
        // The three inner points of the cut are doubled, the two ends are not.
        assert_eq!(chart.vert_point.len(), mesh.points.len() + 3);
        assert_eq!(chart.boundary_edges, 32 + 8);
    }

    #[test]
    fn auto_split_covers_every_triangle_within_the_cone() {
        let mesh = shapes::sphere(24, 32, 0.0);
        let mut topology = Topology::new(&mesh, &[]);
        let mut labels = Vec::new();
        let charts = user_charts(&mesh, &mut topology, &mut labels, 8);
        let mut next = charts.len() as u32;
        let mut scratch = vec![0; mesh.tris.len()];
        let cos_limit = 66f32.to_radians().cos();
        let split = auto_split(
            &mesh,
            &topology,
            &mut labels,
            &mut next,
            &charts[0],
            cos_limit,
            &mut scratch,
        );
        assert!(
            split.len() >= 4 && split.len() <= 20,
            "{} charts",
            split.len()
        );
        let total: usize = split.iter().map(|c| c.tris.len()).sum();
        assert_eq!(total, mesh.tris.len());
        for chart in &split {
            for &tri in &chart.tris {
                let d = math::dot(topology.normals[tri as usize], chart.axis);
                assert!(d > 0.1, "triangle faces away from its chart axis: {d}");
            }
        }
    }
}

#[cfg(test)]
mod bisect_tests {
    use super::*;
    use crate::mesh::shapes;

    #[test]
    fn bisect_halves_a_chart_into_connected_pieces() {
        let mesh = shapes::grid(8, |_, _| 0.0, false);
        let mut topology = Topology::new(&mesh, &[]);
        let mut labels = Vec::new();
        let charts = user_charts(&mesh, &mut topology, &mut labels, 8);
        let mut next = 1;
        let pieces = bisect(&mesh, &topology, &mut labels, &mut next, &charts[0]);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].len() + pieces[1].len(), mesh.tris.len());
        assert_eq!(pieces[0].len(), pieces[1].len());
        // Every piece has its own label, and no triangle kept the old one.
        let first = labels[pieces[0][0] as usize];
        let second = labels[pieces[1][0] as usize];
        assert_ne!(first, second);
        assert!(pieces[0].iter().all(|&t| labels[t as usize] == first));
        assert!(pieces[1].iter().all(|&t| labels[t as usize] == second));
        assert!(labels.iter().all(|&l| l != 0));
    }
}
