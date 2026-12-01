//! Working representation of a mesh: welded *points* (positions) and *wedges*
//! (attribute vertices: one point with one normal and one UV). Triangles index wedges.
//!
//! The host hands out vertices that are already split at UV seams and hard edges; those
//! become wedges, and welding by position recovers the surface topology that both the
//! chart builder and the simplifier need.

use std::collections::HashMap;

use crate::math::{V2, V3};

pub const NONE: u32 = u32::MAX;

/// Edge kinds, as bits. An edge without bits is an ordinary smooth interior edge.
pub const BORDER: u8 = 1;
/// The UV coordinates differ across the edge.
pub const SEAM: u8 = 2;
/// The two triangles use different materials.
pub const MATERIAL: u8 = 4;
/// Only the normals differ across the edge (hard edge).
pub const CREASE: u8 = 8;
/// More than two triangles, or two triangles with inconsistent winding.
pub const NONMANIFOLD: u8 = 16;

#[derive(Clone, Default)]
pub struct WorkMesh {
    pub name: String,
    pub points: Vec<V3>,
    pub wedge_point: Vec<u32>,
    pub wedge_normal: Vec<V3>,
    pub wedge_uv: Vec<V2>,
    /// Three wedge ids per triangle.
    pub tris: Vec<[u32; 3]>,
    pub tri_material: Vec<u32>,
    /// False = `wedge_uv` carries no information (source without UVs).
    pub has_uv: bool,
}

/// A feature edge between points `a < b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureEdge {
    pub a: u32,
    pub b: u32,
    pub kind: u8,
}

/// Material section as the host expects it: a contiguous index range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionRange {
    pub material: u32,
    pub first_index: u32,
    pub index_count: u32,
}

impl WorkMesh {
    /// Builds the working mesh from host-style arrays. `sections` are
    /// `(material, first_index, index_count)`.
    pub fn from_arrays(
        name: &str,
        positions: &[V3],
        normals: &[V3],
        uvs: &[V2],
        indices: &[u32],
        sections: &[SectionRange],
    ) -> Self {
        let mut welded: HashMap<[u32; 3], u32> = HashMap::with_capacity(positions.len());
        let mut points = Vec::new();
        let wedge_point: Vec<u32> = positions
            .iter()
            .map(|p| {
                // `+ 0.0` folds -0.0 into +0.0 so both weld to the same point.
                let key = p.map(|c| (c + 0.0).to_bits());
                *welded.entry(key).or_insert_with(|| {
                    points.push(*p);
                    (points.len() - 1) as u32
                })
            })
            .collect();

        let tri_count = indices.len() / 3;
        let mut tri_material = vec![0u32; tri_count];
        for section in sections {
            let first = (section.first_index / 3) as usize;
            let last = (first + (section.index_count / 3) as usize).min(tri_count);
            for material in &mut tri_material[first.min(last)..last] {
                *material = section.material;
            }
        }
        let has_uv = uvs.iter().any(|uv| uv[0] != 0.0 || uv[1] != 0.0);
        Self {
            name: name.to_owned(),
            points,
            wedge_point,
            wedge_normal: if normals.len() == positions.len() {
                normals.to_vec()
            } else {
                vec![[0.0; 3]; positions.len()]
            },
            wedge_uv: if uvs.len() == positions.len() {
                uvs.to_vec()
            } else {
                vec![[0.0; 2]; positions.len()]
            },
            tris: indices
                .chunks_exact(3)
                .map(|t| [t[0], t[1], t[2]])
                .collect(),
            tri_material,
            has_uv,
        }
    }

    #[inline]
    pub fn tri_points(&self, tri: usize) -> [u32; 3] {
        self.tris[tri].map(|w| self.wedge_point[w as usize])
    }

    #[inline]
    pub fn tri_positions(&self, tri: usize) -> [V3; 3] {
        self.tri_points(tri).map(|p| self.points[p as usize])
    }

    /// All half-edges as `(key, corner)`, sorted by key. The key packs the two point ids
    /// (smaller first); `corner = tri * 3 + i` stands for the edge from corner `i` to
    /// corner `i + 1`. Degenerate triangles (repeated point) contribute nothing.
    pub fn sorted_half_edges(&self) -> Vec<(u64, u32)> {
        let mut edges = Vec::with_capacity(self.tris.len() * 3);
        for tri in 0..self.tris.len() {
            let p = self.tri_points(tri);
            if p[0] == p[1] || p[1] == p[2] || p[2] == p[0] {
                continue;
            }
            for i in 0..3 {
                let (a, b) = (p[i], p[(i + 1) % 3]);
                let key = (u64::from(a.min(b)) << 32) | u64::from(a.max(b));
                edges.push((key, (tri * 3 + i) as u32));
            }
        }
        edges.sort_unstable();
        edges
    }

    /// Calls `visit(a, b, corners)` once per undirected edge with all its half-edges.
    pub fn for_each_edge(sorted: &[(u64, u32)], mut visit: impl FnMut(u32, u32, &[(u64, u32)])) {
        let mut start = 0;
        while start < sorted.len() {
            let key = sorted[start].0;
            let mut end = start + 1;
            while end < sorted.len() && sorted[end].0 == key {
                end += 1;
            }
            visit((key >> 32) as u32, key as u32, &sorted[start..end]);
            start = end;
        }
    }

    /// Wedges of the half-edge `corner` at the edge's smaller and larger point id.
    fn edge_wedges(&self, corner: u32) -> ([u32; 2], bool) {
        let tri = (corner / 3) as usize;
        let i = (corner % 3) as usize;
        let (w0, w1) = (self.tris[tri][i], self.tris[tri][(i + 1) % 3]);
        let forward = self.wedge_point[w0 as usize] < self.wedge_point[w1 as usize];
        if forward {
            ([w0, w1], true)
        } else {
            ([w1, w0], false)
        }
    }

    /// Kind of an edge from its half-edges. `protect_materials` decides whether a
    /// material change counts as a feature.
    pub fn edge_kind(&self, corners: &[(u64, u32)], protect_materials: bool) -> u8 {
        match corners {
            [_] => BORDER,
            [(_, c0), (_, c1)] => {
                let (w0, forward0) = self.edge_wedges(*c0);
                let (w1, forward1) = self.edge_wedges(*c1);
                let mut kind = 0;
                if forward0 == forward1 {
                    kind |= NONMANIFOLD;
                }
                if w0 != w1 {
                    let uv_differs = self.has_uv
                        && (0..2).any(|k| {
                            self.wedge_uv[w0[k] as usize] != self.wedge_uv[w1[k] as usize]
                        });
                    kind |= if uv_differs { SEAM } else { CREASE };
                }
                if protect_materials
                    && self.tri_material[(*c0 / 3) as usize]
                        != self.tri_material[(*c1 / 3) as usize]
                {
                    kind |= MATERIAL;
                }
                kind
            }
            _ => NONMANIFOLD,
        }
    }

    /// All edges that are not plain smooth interior edges.
    pub fn feature_edges(&self, protect_materials: bool) -> Vec<FeatureEdge> {
        let sorted = self.sorted_half_edges();
        let mut out = Vec::new();
        Self::for_each_edge(&sorted, |a, b, corners| {
            let kind = self.edge_kind(corners, protect_materials);
            if kind != 0 {
                out.push(FeatureEdge { a, b, kind });
            }
        });
        out
    }

    /// For every triangle the neighbor across each of its three edges, [`NONE`] at
    /// borders and non-manifold edges.
    pub fn tri_neighbors(&self) -> Vec<[u32; 3]> {
        let sorted = self.sorted_half_edges();
        let mut neighbors = vec![[NONE; 3]; self.tris.len()];
        Self::for_each_edge(&sorted, |_, _, corners| {
            if let [(_, c0), (_, c1)] = corners {
                neighbors[(*c0 / 3) as usize][(*c0 % 3) as usize] = *c1 / 3;
                neighbors[(*c1 / 3) as usize][(*c1 % 3) as usize] = *c0 / 3;
            }
        });
        neighbors
    }

    pub fn surface_area(&self) -> f64 {
        (0..self.tris.len())
            .map(|t| {
                let [a, b, c] = self.tri_positions(t);
                f64::from(crate::math::tri_area(a, b, c))
            })
            .sum()
    }

    /// Flat arrays for the host: positions, normals, uvs per wedge, indices grouped by
    /// material and the matching sections. Unused wedges are dropped.
    pub fn to_host(&self) -> HostMesh {
        let mut order: Vec<u32> = (0..self.tris.len() as u32).collect();
        order.sort_by_key(|&t| self.tri_material[t as usize]);

        let mut remap = vec![NONE; self.wedge_point.len()];
        let mut out = HostMesh::default();
        for &tri in &order {
            let material = self.tri_material[tri as usize];
            match out.sections.last_mut() {
                Some(section) if section.material == material => section.index_count += 3,
                _ => out.sections.push(SectionRange {
                    material,
                    first_index: out.indices.len() as u32,
                    index_count: 3,
                }),
            }
            for wedge in self.tris[tri as usize] {
                let slot = &mut remap[wedge as usize];
                if *slot == NONE {
                    *slot = out.positions.len() as u32;
                    out.positions
                        .push(self.points[self.wedge_point[wedge as usize] as usize]);
                    out.normals.push(self.wedge_normal[wedge as usize]);
                    out.uvs.push(self.wedge_uv[wedge as usize]);
                }
                out.indices.push(*slot);
            }
        }
        out
    }
}

/// A mesh in the flat layout of the plugin ABI.
#[derive(Default)]
pub struct HostMesh {
    pub positions: Vec<V3>,
    pub normals: Vec<V3>,
    pub uvs: Vec<V2>,
    pub indices: Vec<u32>,
    pub sections: Vec<SectionRange>,
}

/// Synthetic meshes for tests and benchmarks.
pub mod shapes {
    use super::*;

    fn finish(
        name: &str,
        positions: Vec<V3>,
        uvs: Vec<V2>,
        indices: Vec<u32>,
        sections: &[SectionRange],
    ) -> WorkMesh {
        let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
        let all = [SectionRange {
            material: 0,
            first_index: 0,
            index_count: indices.len() as u32,
        }];
        let sections = if sections.is_empty() { &all } else { sections };
        WorkMesh::from_arrays(name, &positions, &normals, &uvs, &indices, sections)
    }

    /// A `n × n` quad grid in the XZ plane with a height function, UVs = grid position.
    pub fn grid(n: usize, height: impl Fn(f32, f32) -> f32, with_uv: bool) -> WorkMesh {
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        for z in 0..=n {
            for x in 0..=n {
                let (u, v) = (x as f32 / n as f32, z as f32 / n as f32);
                positions.push([u, height(u, v), v]);
                uvs.push(if with_uv { [u, v] } else { [0.0, 0.0] });
            }
        }
        let mut indices = Vec::new();
        let row = (n + 1) as u32;
        for z in 0..n as u32 {
            for x in 0..n as u32 {
                let i = z * row + x;
                indices.extend_from_slice(&[i, i + row, i + 1, i + 1, i + row, i + row + 1]);
            }
        }
        finish("grid", positions, uvs, indices, &[])
    }

    /// Two grids side by side that share their middle column in space but not in UV:
    /// a UV seam along x = 0.5. The right half optionally uses material 1.
    pub fn seamed_grid(n: usize, two_materials: bool) -> WorkMesh {
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut indices = Vec::new();
        let row = (n + 1) as u32;
        for half in 0..2 {
            let base = positions.len() as u32;
            for z in 0..=n {
                for x in 0..=n {
                    let (u, v) = (x as f32 / n as f32, z as f32 / n as f32);
                    let bump = (u * 9.0 + half as f32).sin() * (v * 7.0).cos() * 0.02;
                    positions.push([(u + half as f32) * 0.5, bump * (u * (1.0 - u)), v]);
                    // Each half gets its own UV island, separated by a gap.
                    uvs.push([u * 0.45 + half as f32 * 0.55, v]);
                }
            }
            for z in 0..n as u32 {
                for x in 0..n as u32 {
                    let i = base + z * row + x;
                    indices.extend_from_slice(&[i, i + row, i + 1, i + 1, i + row, i + row + 1]);
                }
            }
        }
        let half_indices = (indices.len() / 2) as u32;
        let sections = [
            SectionRange {
                material: 0,
                first_index: 0,
                index_count: half_indices,
            },
            SectionRange {
                material: u32::from(two_materials),
                first_index: half_indices,
                index_count: half_indices,
            },
        ];
        finish("seamed", positions, uvs, indices, &sections)
    }

    /// Closed UV sphere without UVs: `rings × segments` quads, poles as fans.
    pub fn sphere(rings: usize, segments: usize, bumps: f32) -> WorkMesh {
        let mut positions = vec![[0.0, 1.0, 0.0]];
        for r in 1..rings {
            let theta = std::f32::consts::PI * r as f32 / rings as f32;
            for s in 0..segments {
                let phi = std::f32::consts::TAU * s as f32 / segments as f32;
                let radius = 1.0 + bumps * (theta * 6.0).sin() * (phi * 5.0).cos();
                positions.push([
                    radius * theta.sin() * phi.cos(),
                    radius * theta.cos(),
                    radius * theta.sin() * phi.sin(),
                ]);
            }
        }
        positions.push([0.0, -1.0, 0.0]);
        let last = (positions.len() - 1) as u32;
        let seg = segments as u32;
        let ring = |r: u32, s: u32| 1 + (r - 1) * seg + s % seg;
        let mut indices = Vec::new();
        for s in 0..seg {
            indices.extend_from_slice(&[0, ring(1, s + 1), ring(1, s)]);
            for r in 1..rings as u32 - 1 {
                let (a, b, c, d) = (
                    ring(r, s),
                    ring(r, s + 1),
                    ring(r + 1, s),
                    ring(r + 1, s + 1),
                );
                indices.extend_from_slice(&[a, b, c, b, d, c]);
            }
            let r = rings as u32 - 1;
            indices.extend_from_slice(&[last, ring(r, s), ring(r, s + 1)]);
        }
        let uvs = vec![[0.0, 0.0]; positions.len()];
        finish("sphere", positions, uvs, indices, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_has_only_border_features() {
        let mesh = shapes::grid(4, |_, _| 0.0, true);
        assert_eq!(mesh.points.len(), 25);
        let features = mesh.feature_edges(true);
        assert_eq!(features.len(), 16);
        assert!(features.iter().all(|e| e.kind == BORDER));
    }

    #[test]
    fn seam_and_material_boundary_are_detected() {
        let mesh = shapes::seamed_grid(4, true);
        // Welding joins the two halves along the middle column.
        assert_eq!(mesh.points.len(), 2 * 25 - 5);
        let features = mesh.feature_edges(true);
        let seams: Vec<_> = features.iter().filter(|e| e.kind & SEAM != 0).collect();
        assert_eq!(seams.len(), 4);
        assert!(seams.iter().all(|e| e.kind == SEAM | MATERIAL));
        let unprotected = mesh.feature_edges(false);
        assert!(unprotected.iter().all(|e| e.kind & MATERIAL == 0));
    }

    #[test]
    fn sphere_is_closed_and_manifold() {
        let mesh = shapes::sphere(8, 12, 0.0);
        assert!(mesh.feature_edges(true).is_empty());
        let neighbors = mesh.tri_neighbors();
        assert!(neighbors.iter().all(|n| n.iter().all(|&t| t != NONE)));
    }

    #[test]
    fn host_layout_groups_triangles_by_material() {
        let mesh = shapes::seamed_grid(2, true);
        let host = mesh.to_host();
        assert_eq!(host.sections.len(), 2);
        assert_eq!(
            host.sections[0].index_count + host.sections[1].index_count,
            48
        );
        assert_eq!(host.sections[1].first_index, host.sections[0].index_count);
        assert_eq!(host.indices.len(), 48);
    }
}
