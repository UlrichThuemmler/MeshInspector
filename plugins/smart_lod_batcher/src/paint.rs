//! Seam painting: strokes are curves on the surface, independent of the mesh topology.
//!
//! A stroke is a list of surface points (position, normal, triangle). Nothing here
//! touches the mesh or vertex attributes; the strokes only become mesh edges when the
//! UVs are generated ([`bake`]). Width and thickness are tolerances of the tool, the
//! seam itself is always the single center line.

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use crate::bvh::{ray_triangle, Bvh};
use crate::charts::edge_key;
use crate::math::{self, V3};
use crate::mesh::{WorkMesh, BORDER, NONE};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfacePoint {
    pub position: V3,
    pub normal: V3,
    pub mesh: u32,
    pub tri: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub points: Vec<SurfacePoint>,
}

impl Stroke {
    pub fn length(&self) -> f32 {
        self.points
            .windows(2)
            .map(|w| math::distance(w[0].position, w[1].position))
            .sum()
    }
}

/// Ray casts and nearest-point queries against the source meshes.
pub struct Picker {
    bvhs: Vec<Bvh>,
    /// Connected component of every triangle, per mesh.
    components: Vec<Vec<u32>>,
    /// Meshes the viewport does not show. A ray passes through them: what cannot be
    /// seen must neither catch the brush nor shield a seam from the eraser.
    hidden: Vec<bool>,
}

impl Picker {
    /// `keep_going` is asked between meshes and may cancel.
    pub fn build(sources: &[WorkMesh], keep_going: &mut dyn FnMut(f32) -> bool) -> Option<Self> {
        let total: usize = sources.iter().map(|m| m.tris.len()).sum::<usize>().max(1);
        let mut done = 0;
        let mut bvhs = Vec::new();
        let mut components = Vec::new();
        for mesh in sources {
            if !keep_going(done as f32 / total as f32) {
                return None;
            }
            bvhs.push(Bvh::build(mesh.tris.len(), |t| {
                math::bounds(&mesh.tri_positions(t))
            }));
            let neighbors = mesh.tri_neighbors();
            let mut labels = vec![NONE; mesh.tris.len()];
            let all: Vec<u32> = (0..mesh.tris.len() as u32).collect();
            crate::charts::components(&all, &mut labels, 0, &neighbors, |_, _, _| true);
            components.push(labels);
            done += mesh.tris.len();
        }
        let hidden = vec![false; bvhs.len()];
        Some(Self {
            bvhs,
            components,
            hidden,
        })
    }

    /// Tells the picker which meshes the viewport shows; the others are skipped by
    /// [`Self::raycast`] and [`Self::nearest_any`].
    pub fn set_visible(&mut self, visible: impl Fn(usize) -> bool) {
        for (index, hidden) in self.hidden.iter_mut().enumerate() {
            *hidden = !visible(index);
        }
    }

    fn point(sources: &[WorkMesh], mesh: usize, tri: u32, position: V3) -> SurfacePoint {
        let [a, b, c] = sources[mesh].tri_positions(tri as usize);
        SurfacePoint {
            position,
            normal: math::normalize(math::tri_normal(a, b, c)),
            mesh: mesh as u32,
            tri,
        }
    }

    /// The first visible surface the ray hits, front or back side.
    pub fn raycast(&self, sources: &[WorkMesh], origin: V3, direction: V3) -> Option<SurfacePoint> {
        let mut best: Option<(usize, u32, f32)> = None;
        for (index, bvh) in self.bvhs.iter().enumerate() {
            if self.hidden[index] {
                continue;
            }
            let mesh = &sources[index];
            let hit = bvh.raycast(origin, direction, |t| {
                let [a, b, c] = mesh.tri_positions(t as usize);
                ray_triangle(origin, direction, a, b, c).map(|hit| hit.0)
            });
            if let Some((tri, t)) = hit {
                if best.is_none_or(|(_, _, nearest)| t < nearest) {
                    best = Some((index, tri, t));
                }
            }
        }
        best.map(|(mesh, tri, t)| {
            let position = math::add(origin, math::scale(direction, t));
            Self::point(sources, mesh, tri, position)
        })
    }

    /// The point of `mesh` nearest to `position`.
    pub fn nearest(&self, sources: &[WorkMesh], mesh: u32, position: V3) -> Option<SurfacePoint> {
        let source = &sources[mesh as usize];
        let closest = |t: u32| {
            let [a, b, c] = source.tri_positions(t as usize);
            math::closest_on_triangle(position, a, b, c)
        };
        let (tri, _) =
            self.bvhs[mesh as usize].nearest(position, |t| math::distance(position, closest(t)))?;
        Some(Self::point(sources, mesh as usize, tri, closest(tri)))
    }

    /// The point of any visible mesh nearest to `position`.
    pub fn nearest_any(&self, sources: &[WorkMesh], position: V3) -> Option<SurfacePoint> {
        (0..sources.len() as u32)
            .filter(|mesh| !self.hidden[*mesh as usize])
            .filter_map(|mesh| self.nearest(sources, mesh, position))
            .min_by(|a, b| {
                math::distance(a.position, position)
                    .total_cmp(&math::distance(b.position, position))
            })
    }

    pub fn component(&self, point: &SurfacePoint) -> (u32, u32) {
        (
            point.mesh,
            self.components[point.mesh as usize][point.tri as usize],
        )
    }
}

/// The viewport camera: rays through pixels and pixels of world points.
#[derive(Clone, Copy)]
pub struct Camera {
    view_proj: [f64; 16],
    inverse: [f64; 16],
    pub size: [f32; 2],
    pub eye: V3,
}

fn invert(m: &[f64; 16]) -> Option<[f64; 16]> {
    let mut inv = [0.0; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
        + m[9] * m[7] * m[14]
        + m[13] * m[6] * m[11]
        - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
        - m[8] * m[7] * m[14]
        - m[12] * m[6] * m[11]
        + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
        + m[8] * m[7] * m[13]
        + m[12] * m[5] * m[11]
        - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
        - m[8] * m[6] * m[13]
        - m[12] * m[5] * m[10]
        + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
        - m[9] * m[3] * m[14]
        - m[13] * m[2] * m[11]
        + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
        + m[8] * m[3] * m[14]
        + m[12] * m[2] * m[11]
        - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
        - m[8] * m[3] * m[13]
        - m[12] * m[1] * m[11]
        + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
        + m[8] * m[2] * m[13]
        + m[12] * m[1] * m[10]
        - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
        + m[5] * m[3] * m[14]
        + m[13] * m[2] * m[7]
        - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
        - m[4] * m[3] * m[14]
        - m[12] * m[2] * m[7]
        + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
        + m[4] * m[3] * m[13]
        + m[12] * m[1] * m[7]
        - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
        - m[4] * m[2] * m[13]
        - m[12] * m[1] * m[6]
        + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
        - m[5] * m[3] * m[10]
        - m[9] * m[2] * m[7]
        + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
        + m[4] * m[3] * m[10]
        + m[8] * m[2] * m[7]
        - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
        - m[4] * m[3] * m[9]
        - m[8] * m[1] * m[7]
        + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
        + m[4] * m[2] * m[9]
        + m[8] * m[1] * m[6]
        - m[8] * m[2] * m[5];
    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    Some(inv.map(|v| v / det))
}

/// Column-major matrix times (x, y, z, w).
fn transform(m: &[f64; 16], v: [f64; 4]) -> [f64; 4] {
    [0, 1, 2, 3].map(|row| (0..4).map(|col| m[col * 4 + row] * v[col]).sum())
}

impl Camera {
    /// `view_proj` is column-major with depth 0..1; `size` in points.
    pub fn new(view_proj: [f32; 16], size: [f32; 2], eye: V3) -> Option<Self> {
        let view_proj = view_proj.map(f64::from);
        Some(Self {
            inverse: invert(&view_proj)?,
            view_proj,
            size,
            eye,
        })
    }

    /// Ray through a viewport position (points from the top-left corner).
    pub fn ray(&self, pixel: [f32; 2]) -> (V3, V3) {
        let x = f64::from(pixel[0] / self.size[0]) * 2.0 - 1.0;
        let y = 1.0 - f64::from(pixel[1] / self.size[1]) * 2.0;
        let unproject = |depth: f64| {
            let p = transform(&self.inverse, [x, y, depth, 1.0]);
            [0, 1, 2].map(|k| (p[k] / p[3]) as f32)
        };
        let near = unproject(0.0);
        let far = unproject(1.0);
        (near, math::normalize(math::sub(far, near)))
    }

    /// Viewport position of a world point; `None` behind the camera.
    pub fn project(&self, point: V3) -> Option<[f32; 2]> {
        let p = transform(
            &self.view_proj,
            [
                f64::from(point[0]),
                f64::from(point[1]),
                f64::from(point[2]),
                1.0,
            ],
        );
        if p[3] <= 0.0 {
            return None;
        }
        Some([
            ((p[0] / p[3] + 1.0) * 0.5 * f64::from(self.size[0])) as f32,
            ((1.0 - p[1] / p[3]) * 0.5 * f64::from(self.size[1])) as f32,
        ])
    }

    /// World size of one point of the screen at `point`.
    pub fn world_per_pixel(&self, point: V3) -> f32 {
        let Some(pixel) = self.project(point) else {
            return 0.0;
        };
        let (_, d0) = self.ray(pixel);
        let (_, d1) = self.ray([pixel[0] + 1.0, pixel[1]]);
        math::length(math::sub(d1, d0)) * math::distance(self.eye, point)
    }
}

/// Why a Shift-click line cannot be drawn.
#[derive(Debug, PartialEq, Eq)]
pub enum LineError {
    /// The anchor is hidden or off screen from this view.
    AnchorHidden,
    /// The straight screen line leaves the surface.
    LeavesSurface,
    /// The line would jump to another part or across a depth gap.
    Jump,
}

/// Screen distance between two samples of a projected line, in points.
const LINE_STEP: f32 = 4.0;
/// Two samples are never taken closer together on screen than this, in points. A gap
/// that is still there at this distance is a depth discontinuity, not a steep flank.
const MIN_STEP: f32 = 0.05;
/// A single line never gets more points than this.
const MAX_LINE_POINTS: usize = 50_000;

/// Samples a straight screen line and refines it until the points are a curve *on* the
/// surface.
///
/// A fixed screen step is not enough: zoomed out — as one is for a long line — a few
/// pixels are a long way in space, so the straight chords between samples cut through
/// bumps, and a tolerance that grows with the step lets the line hop from an occluding
/// edge to whatever lies behind it. Instead every step is halved on screen until its
/// two ends are at most `spacing` apart in space. On a continuous surface that always
/// ends; across a depth gap the ends stay apart however small the step gets, and that
/// is what makes it a jump.
struct Tracer<'a> {
    picker: &'a Picker,
    sources: &'a [WorkMesh],
    camera: &'a Camera,
    component: (u32, u32),
    from: [f32; 2],
    to: [f32; 2],
    pixels: f32,
    spacing: f32,
    thickness: f32,
    out: Vec<SurfacePoint>,
}

impl Tracer<'_> {
    fn cast(&self, t: f32) -> Result<SurfacePoint, LineError> {
        let pixel = [
            self.from[0] + (self.to[0] - self.from[0]) * t,
            self.from[1] + (self.to[1] - self.from[1]) * t,
        ];
        let (origin, direction) = self.camera.ray(pixel);
        let hit = self
            .picker
            .raycast(self.sources, origin, direction)
            .ok_or(LineError::LeavesSurface)?;
        if self.picker.component(&hit) != self.component {
            return Err(LineError::Jump);
        }
        Ok(hit)
    }

    /// Appends the way from `a` (already in `out`) to `b`.
    fn connect(
        &mut self,
        a: &SurfacePoint,
        ta: f32,
        b: SurfacePoint,
        tb: f32,
    ) -> Result<(), LineError> {
        let gap = math::distance(a.position, b.position);
        // Chords shorter than half a pixel cannot be told apart on screen; without this
        // floor a far-away camera would ask for thousands of points per step.
        let limit = self
            .spacing
            .max(self.camera.world_per_pixel(b.position) * 0.5);
        if gap <= limit {
            self.out.push(b);
            return Ok(());
        }
        if (tb - ta) * self.pixels <= MIN_STEP {
            // As fine as it gets and still apart: `thickness` is how deep a step the
            // tool may take for one (a crease, the lip of a scale).
            if gap > self.thickness.max(limit) {
                return Err(LineError::Jump);
            }
            self.out.push(b);
            return Ok(());
        }
        if self.out.len() >= MAX_LINE_POINTS {
            return Err(LineError::Jump);
        }
        let tm = (ta + tb) * 0.5;
        let middle = self.cast(tm)?;
        self.connect(a, ta, middle, tm)?;
        self.connect(&middle, tm, b, tb)
    }
}

/// The points after `start` of the straight screen line from `start` to `target`
/// (viewport points), on the visible surface and at most `spacing` apart. `start` must
/// be visible; fails rather than bridging gaps, occluders or other parts of the mesh.
pub fn trace(
    picker: &Picker,
    sources: &[WorkMesh],
    camera: &Camera,
    start: &SurfacePoint,
    target: [f32; 2],
    spacing: f32,
    thickness: f32,
) -> Result<Vec<SurfacePoint>, LineError> {
    let from = camera
        .project(start.position)
        .ok_or(LineError::AnchorHidden)?;
    let pixels = ((target[0] - from[0]).powi(2) + (target[1] - from[1]).powi(2)).sqrt();
    let steps = ((pixels / LINE_STEP).ceil() as usize).clamp(1, 2000);
    let mut tracer = Tracer {
        picker,
        sources,
        camera,
        component: picker.component(start),
        from,
        to: target,
        pixels,
        spacing,
        thickness,
        out: Vec::new(),
    };
    let mut previous = (*start, 0.0);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let hit = tracer.cast(t)?;
        tracer.connect(&previous.0, previous.1, hit, t)?;
        previous = (hit, t);
    }
    Ok(tracer.out)
}

/// The straight line on screen from `anchor` to `target` (viewport points), projected
/// onto the visible surface with points at most `spacing` apart. Fails rather than
/// bridging gaps, occluders or jumps to another part of the mesh.
pub fn surface_line(
    picker: &Picker,
    sources: &[WorkMesh],
    camera: &Camera,
    anchor: &SurfacePoint,
    target: [f32; 2],
    spacing: f32,
    thickness: f32,
) -> Result<Vec<SurfacePoint>, LineError> {
    let start = camera
        .project(anchor.position)
        .ok_or(LineError::AnchorHidden)?;
    let (origin, direction) = camera.ray(start);
    let visible = picker
        .raycast(sources, origin, direction)
        .ok_or(LineError::AnchorHidden)?;
    // Something in front of the anchor: the line would start on another surface.
    let tolerance = thickness.max(camera.world_per_pixel(anchor.position) * 2.0);
    if math::distance(visible.position, anchor.position) > tolerance {
        return Err(LineError::AnchorHidden);
    }
    let mut points = vec![*anchor];
    points.extend(trace(
        picker, sources, camera, anchor, target, spacing, thickness,
    )?);
    Ok(points)
}

/// The Shift line from `anchor` to the end `end` of an existing stroke, ending exactly
/// on it, so the bake sees one connected seam. `None` if `end` is hidden from this view
/// or the line cannot be drawn.
pub fn line_to_end(
    picker: &Picker,
    sources: &[WorkMesh],
    camera: &Camera,
    anchor: &SurfacePoint,
    end: &SurfacePoint,
    spacing: f32,
    thickness: f32,
) -> Option<Vec<SurfacePoint>> {
    let target = camera.project(end.position)?;
    let mut points =
        surface_line(picker, sources, camera, anchor, target, spacing, thickness).ok()?;
    let last = points.last_mut()?;
    let tolerance = thickness.max(camera.world_per_pixel(end.position) * 2.0);
    if last.mesh != end.mesh || math::distance(last.position, end.position) > tolerance {
        return None;
    }
    *last = *end;
    Some(points)
}

/// The end of a stroke within `radius` of `near` on the same side of the surface, the
/// nearest if there are several. `except` (the anchor) is not offered: a line from the
/// anchor to itself is no line.
pub fn snap_to_end(
    strokes: &[Arc<Stroke>],
    near: &SurfacePoint,
    radius: f32,
    except: Option<V3>,
) -> Option<SurfacePoint> {
    strokes
        .iter()
        .flat_map(|s| [s.points.first(), s.points.last()])
        .flatten()
        .filter(|end| {
            end.mesh == near.mesh
                && except != Some(end.position)
                && math::dot(end.normal, near.normal) > 0.0
                && math::distance(end.position, near.position) < radius
        })
        .min_by(|a, b| {
            math::distance(a.position, near.position)
                .total_cmp(&math::distance(b.position, near.position))
        })
        .copied()
}

/// A circle of `radius` around `center` laid onto the surface, closed (the last point
/// repeats the first). A flat ring in the tangent plane sinks into every bump and
/// hollow, and half a ring is hard to find on a busy sculpt.
pub fn surface_ring(
    picker: &Picker,
    sources: &[WorkMesh],
    center: &SurfacePoint,
    radius: f32,
) -> Vec<SurfacePoint> {
    const SEGMENTS: usize = 32;
    let (tangent, bitangent) = crate::unwrap::plane_basis(center.normal);
    (0..=SEGMENTS)
        .map(|i| {
            let angle = (i % SEGMENTS) as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
            let flat = math::add(
                center.position,
                math::add(
                    math::scale(tangent, angle.cos() * radius),
                    math::scale(bitangent, angle.sin() * radius),
                ),
            );
            picker
                .nearest(sources, center.mesh, flat)
                // Around a sharp edge the nearest point can be on a face that looks
                // the other way; there the flat ring is the better picture.
                .filter(|on| math::dot(on.normal, center.normal) > 0.0)
                .unwrap_or(SurfacePoint {
                    position: flat,
                    ..*center
                })
        })
        .collect()
}

/// Mirror plane of the mirror mode: perpendicular to `axis`, at `offsets[mesh]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Mirror {
    pub axis: usize,
    /// Position of the plane along `axis`, per mesh.
    pub offsets: Vec<f32>,
    /// The mirror image may lie on another mesh (left and right part as two meshes).
    /// Only meaningful when all meshes share one plane.
    pub across_meshes: bool,
}

impl Mirror {
    pub fn offset(&self, mesh: u32) -> f32 {
        self.offsets.get(mesh as usize).copied().unwrap_or(0.0)
    }

    pub fn reflect(&self, mesh: u32, mut position: V3) -> V3 {
        position[self.axis] = 2.0 * self.offset(mesh) - position[self.axis];
        position
    }

    /// The mesh the mirror image of a stroke starting at `first` belongs to.
    pub fn target_mesh(
        &self,
        picker: &Picker,
        sources: &[WorkMesh],
        first: &SurfacePoint,
    ) -> Option<u32> {
        if !self.across_meshes {
            return Some(first.mesh);
        }
        let reflected = self.reflect(first.mesh, first.position);
        picker.nearest_any(sources, reflected).map(|p| p.mesh)
    }

    /// The mirror image of `point`, put back onto the surface of mesh `target`: sculpts
    /// are rarely exactly symmetric, the nearest surface point is what the user means.
    pub fn onto(
        &self,
        picker: &Picker,
        sources: &[WorkMesh],
        target: u32,
        point: &SurfacePoint,
    ) -> Option<SurfacePoint> {
        picker.nearest(sources, target, self.reflect(point.mesh, point.position))
    }

    pub fn point(
        &self,
        picker: &Picker,
        sources: &[WorkMesh],
        point: &SurfacePoint,
    ) -> Option<SurfacePoint> {
        let target = self.target_mesh(picker, sources, point)?;
        self.onto(picker, sources, target, point)
    }

    /// The mirror image of a stroke. `None` if it would lie on the stroke itself (all
    /// points within `merge`) — a stroke along the mirror plane is not doubled.
    pub fn stroke(
        &self,
        picker: &Picker,
        sources: &[WorkMesh],
        points: &[SurfacePoint],
        merge: f32,
    ) -> Option<Vec<SurfacePoint>> {
        let target = self.target_mesh(picker, sources, points.first()?)?;
        let mut out: Vec<SurfacePoint> = Vec::with_capacity(points.len());
        let mut apart = false;
        for point in points {
            let image = self.onto(picker, sources, target, point)?;
            apart |=
                image.mesh != point.mesh || math::distance(image.position, point.position) > merge;
            if out
                .last()
                .is_none_or(|last| last.position != image.position)
            {
                out.push(image);
            }
        }
        (apart && out.len() >= 2).then_some(out)
    }
}

/// A plane in space: all points `p` with `dot(normal, p) == offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub normal: V3,
    pub offset: f32,
}

impl Plane {
    /// The plane perpendicular to `axis` (0 = X, 1 = Y, 2 = Z) at `offset`. Its
    /// distances are the plain coordinate differences, to the last bit.
    pub fn axis(axis: usize, offset: f32) -> Self {
        let mut normal = [0.0; 3];
        normal[axis.min(2)] = 1.0;
        Self { normal, offset }
    }

    /// The plane through three points; `None` if they lie on one line.
    pub fn through(a: V3, b: V3, c: V3) -> Option<Self> {
        let normal = math::cross(math::sub(b, a), math::sub(c, a));
        if math::length(normal) <= 0.0 || !math::length(normal).is_finite() {
            return None;
        }
        let normal = math::normalize(normal);
        Some(Self {
            normal,
            offset: math::dot(normal, a),
        })
    }

    /// Signed distance of `point` (for a unit normal), positive on the normal's side.
    pub fn distance(&self, point: V3) -> f32 {
        math::dot(self.normal, point) - self.offset
    }
}

/// The cut of `mesh` with `plane` as strokes: one per connected piece of the cut,
/// closed loops ending on their first point. Points closer than `spacing` are thinned
/// out. Vertices exactly on the plane count as lying on its positive side, so a mesh
/// modeled symmetrically around the plane is cut once, not twice.
pub fn plane_section(
    mesh: &WorkMesh,
    mesh_index: u32,
    plane: &Plane,
    spacing: f32,
) -> Vec<Vec<SurfacePoint>> {
    section_paths(mesh, mesh_index, plane)
        .iter()
        .filter_map(|path| thin(path, spacing))
        .collect()
}

/// The pieces of the cut with every crossed edge as a point, in order.
fn section_paths(mesh: &WorkMesh, mesh_index: u32, plane: &Plane) -> Vec<Vec<SurfacePoint>> {
    let height: Vec<f32> = mesh.points.iter().map(|p| plane.distance(*p)).collect();
    let above = |point: u32| height[point as usize] >= 0.0;
    // One segment per cut triangle, between the two edges the plane crosses.
    let mut segments: Vec<([u64; 2], u32)> = Vec::new();
    let mut at_edge: HashMap<u64, [u32; 2]> = HashMap::new();
    for tri in 0..mesh.tris.len() {
        let p = mesh.tri_points(tri);
        let side = p.map(above);
        if side[0] == side[1] && side[1] == side[2] {
            continue;
        }
        let mut keys = [0u64; 2];
        let mut found = 0;
        for i in 0..3 {
            let j = (i + 1) % 3;
            if side[i] != side[j] && found < 2 {
                keys[found] = edge_key(p[i], p[j]);
                found += 1;
            }
        }
        if found < 2 || keys[0] == keys[1] {
            continue;
        }
        let index = segments.len() as u32;
        segments.push((keys, tri as u32));
        for key in keys {
            let slots = at_edge.entry(key).or_insert([NONE; 2]);
            // A third triangle at an edge (non-manifold) is left out; the cut ends there.
            if let Some(slot) = slots.iter_mut().find(|s| **s == NONE) {
                *slot = index;
            }
        }
    }
    let position = |key: u64| -> V3 {
        // Always from the smaller to the larger point id, so both triangles at an edge
        // get the same point to the last bit.
        let (a, b) = ((key >> 32) as usize, (key & 0xffff_ffff) as usize);
        let span = height[b] - height[a];
        let t = if span == 0.0 {
            0.0
        } else {
            (-height[a] / span).clamp(0.0, 1.0)
        };
        math::lerp(mesh.points[a], mesh.points[b], t)
    };
    let surface = |key: u64, tri: u32| -> SurfacePoint {
        let [a, b, c] = mesh.tri_positions(tri as usize);
        SurfacePoint {
            position: position(key),
            normal: math::normalize(math::tri_normal(a, b, c)),
            mesh: mesh_index,
            tri,
        }
    };

    let mut used = vec![false; segments.len()];
    let walk = |first: u32, from: u64, used: &mut Vec<bool>| -> Vec<SurfacePoint> {
        let mut path = vec![surface(from, segments[first as usize].1)];
        let (mut segment, mut key) = (first, from);
        loop {
            used[segment as usize] = true;
            let (keys, tri) = segments[segment as usize];
            key = if keys[0] == key { keys[1] } else { keys[0] };
            path.push(surface(key, tri));
            let next = at_edge[&key]
                .into_iter()
                .find(|&s| s != NONE && !used[s as usize]);
            match next {
                Some(next) => segment = next,
                None => break,
            }
        }
        path
    };
    let mut paths = Vec::new();
    // Open pieces first, from their ends (an edge at a border has one segment), so a
    // piece is not started in its middle and split in two.
    for (index, (keys, _)) in segments.iter().enumerate() {
        for key in keys {
            if !used[index] && at_edge[key].contains(&NONE) {
                paths.push(walk(index as u32, *key, &mut used));
            }
        }
    }
    for index in 0..segments.len() {
        if !used[index] {
            paths.push(walk(index as u32, segments[index].0[0], &mut used));
        }
    }

    paths
}

/// Drops points of a cut closer than `spacing` to the one before. `None` if nothing
/// with a length is left.
fn thin(path: &[SurfacePoint], spacing: f32) -> Option<Vec<SurfacePoint>> {
    let mut out: Vec<SurfacePoint> = Vec::new();
    for (i, point) in path.iter().enumerate() {
        let far_enough = out
            .last()
            .is_none_or(|kept| math::distance(kept.position, point.position) >= spacing);
        if far_enough {
            out.push(*point);
        } else if i + 1 == path.len() {
            // The last point closes a loop or reaches the border: it stays.
            if out.len() > 1 {
                out.pop();
            }
            out.push(*point);
        }
    }
    (out.len() > 2 || (out.len() == 2 && out[0].position != out[1].position)).then_some(out)
}

/// Shortest screen distance, in points, that counts as a slice line and not a click.
pub const SLICE_MIN_PIXELS: f32 = 6.0;

/// Screen length of the line `from`–`to`, in points.
fn screen_length(from: [f32; 2], to: [f32; 2]) -> f32 {
    ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt()
}

/// What the rays through `steps + 1` evenly spaced positions of the screen line hit.
fn line_hits(
    picker: &Picker,
    sources: &[WorkMesh],
    camera: &Camera,
    from: [f32; 2],
    to: [f32; 2],
    steps: usize,
) -> Vec<Option<SurfacePoint>> {
    (0..=steps)
        .map(|step| {
            let t = step as f32 / steps as f32;
            let pixel = [
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
            ];
            let (origin, direction) = camera.ray(pixel);
            picker.raycast(sources, origin, direction)
        })
        .collect()
}

/// The preview of a slice while the line is being drawn: the part of the cut that is
/// seen under the line, as pieces of visible surface. Made from ray casts alone — a
/// few hundred at most, whatever the size of the meshes — so it can follow the pointer
/// every frame; the cut around the mesh ([`slice`]) walks whole meshes and is only made
/// when the button is released.
pub fn slice_preview(
    picker: &Picker,
    sources: &[WorkMesh],
    camera: &Camera,
    from: [f32; 2],
    to: [f32; 2],
) -> Vec<Vec<SurfacePoint>> {
    let pixels = screen_length(from, to);
    if pixels.is_nan() || pixels < SLICE_MIN_PIXELS {
        return Vec::new();
    }
    let steps = ((pixels / 3.0).ceil() as usize).clamp(2, 256);
    let mut pieces: Vec<Vec<SurfacePoint>> = Vec::new();
    // A ray that runs exactly along an edge can slip through a closed surface; one
    // miss alone does not end a piece, two in a row are a gap.
    let mut misses = 2;
    for hit in line_hits(picker, sources, camera, from, to, steps) {
        match hit {
            Some(hit) => {
                // Another part or another mesh begins a new piece: no line through
                // the air between them.
                let continues = misses < 2
                    && pieces
                        .last()
                        .and_then(|piece| piece.last())
                        .is_some_and(|last| picker.component(last) == picker.component(&hit));
                if continues {
                    if let Some(piece) = pieces.last_mut() {
                        piece.push(hit);
                    }
                } else {
                    pieces.push(vec![hit]);
                }
                misses = 0;
            }
            None => misses += 1,
        }
    }
    pieces.retain(|piece| piece.len() >= 2);
    pieces
}

/// The slice tool: the straight screen line `from`–`to` and the view direction span a
/// plane; its cut with the surface becomes seams all the way around. Cut are the
/// visible meshes the line passes over, and of each only the pieces of the cut that
/// the line touches on the visible surface — a loop around another part that merely
/// lies in the same plane (behind, or beyond the ends of the line) is not wanted.
/// Empty if the line is shorter than [`SLICE_MIN_PIXELS`] or touches nothing.
pub fn slice(
    picker: &Picker,
    sources: &[WorkMesh],
    camera: &Camera,
    from: [f32; 2],
    to: [f32; 2],
    spacing: f32,
) -> Vec<Vec<SurfacePoint>> {
    let pixels = screen_length(from, to);
    if pixels.is_nan() || pixels < SLICE_MIN_PIXELS {
        return Vec::new();
    }
    let (origin, direction) = camera.ray(from);
    let (end_origin, end_direction) = camera.ray(to);
    let Some(plane) = Plane::through(
        origin,
        math::add(origin, direction),
        math::add(end_origin, end_direction),
    ) else {
        return Vec::new();
    };
    // Every ray through the line lies in the plane, so what it hits is on the cut.
    let steps = ((pixels / 2.0).ceil() as usize).clamp(2, 1024);
    let mut touched: HashMap<u32, HashSet<u32>> = HashMap::new();
    for hit in line_hits(picker, sources, camera, from, to, steps)
        .into_iter()
        .flatten()
    {
        touched.entry(hit.mesh).or_default().insert(hit.tri);
    }
    let mut meshes: Vec<u32> = touched.keys().copied().collect();
    meshes.sort_unstable();
    let mut out = Vec::new();
    for mesh in meshes {
        let tris = &touched[&mesh];
        out.extend(
            section_paths(&sources[mesh as usize], mesh, &plane)
                .iter()
                .filter(|path| path.iter().any(|point| tris.contains(&point.tri)))
                .filter_map(|path| thin(path, spacing)),
        );
    }
    out
}

/// Calms a freehand stroke: Laplacian smoothing of the interior points (the ends stay),
/// each pass followed by putting the points back onto the surface, then dropping points
/// closer than `spacing`. `strength` is 0..1.
pub fn smooth(
    picker: &Picker,
    sources: &[WorkMesh],
    points: &[SurfacePoint],
    strength: f32,
    spacing: f32,
) -> Vec<SurfacePoint> {
    let mut points = points.to_vec();
    let passes = (strength.clamp(0.0, 1.0) * 8.0).round() as usize;
    for _ in 0..passes {
        if points.len() < 3 {
            break;
        }
        let before: Vec<V3> = points.iter().map(|p| p.position).collect();
        for i in 1..points.len() - 1 {
            let target = math::lerp(before[i - 1], before[i + 1], 0.5);
            let moved = math::lerp(before[i], target, 0.5);
            if let Some(on_surface) = picker.nearest(sources, points[i].mesh, moved) {
                points[i] = on_surface;
            }
        }
    }
    let mut out: Vec<SurfacePoint> = Vec::with_capacity(points.len());
    for (i, point) in points.iter().enumerate() {
        let last = i + 1 == points.len();
        let far_enough = out
            .last()
            .is_none_or(|kept| math::distance(kept.position, point.position) >= spacing);
        if far_enough {
            out.push(*point);
        } else if last {
            // The end of the stroke is where the user stopped; it replaces a neighbor
            // that is too close rather than being dropped.
            if out.len() > 1 {
                out.pop();
            }
            out.push(*point);
        }
    }
    out
}

#[derive(Clone, Default)]
struct State {
    strokes: Vec<Arc<Stroke>>,
    anchor: Option<SurfacePoint>,
    /// Identifies the set of strokes. Undo brings the old value back with the old
    /// strokes, so results built from them count as current again.
    revision: u64,
}

/// All strokes of a workspace with the anchor of the next Shift-click and the edit
/// history. Strokes are shared between history entries, so an undo step costs a list
/// of pointers, never a copy of geometry.
#[derive(Default)]
pub struct Canvas {
    state: State,
    undo: Vec<State>,
    redo: Vec<State>,
    counter: u64,
}

impl Canvas {
    pub fn strokes(&self) -> &[Arc<Stroke>] {
        &self.state.strokes
    }

    pub fn anchor(&self) -> Option<&SurfacePoint> {
        self.state.anchor.as_ref()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Identifies the current set of strokes; the UV stage remembers the value it was
    /// built from and is stale when it differs.
    pub fn revision(&self) -> u64 {
        self.state.revision
    }

    /// Starts one undoable action; a new action discards the redo branch.
    fn record(&mut self) {
        self.undo.push(self.state.clone());
        self.redo.clear();
    }

    /// The strokes changed: they get a revision no earlier state had.
    fn touch(&mut self) {
        self.counter += 1;
        self.state.revision = self.counter;
    }

    /// A click without a stroke: only the anchor moves.
    pub fn set_anchor(&mut self, anchor: SurfacePoint) {
        self.record();
        // The anchor is not a seam: the revision of the strokes stays.
        self.state.anchor = Some(anchor);
    }

    /// Adds a stroke (freehand or line) as one action; its end becomes the anchor.
    pub fn add_stroke(&mut self, points: Vec<SurfacePoint>) {
        let anchor = points.last().copied();
        self.add_strokes(vec![points], anchor);
    }

    /// Adds several strokes as one action (a stroke with its mirror image, the cut of a
    /// plane). `anchor` replaces the anchor if given. False if there was nothing to add.
    pub fn add_strokes(
        &mut self,
        strokes: Vec<Vec<SurfacePoint>>,
        anchor: Option<SurfacePoint>,
    ) -> bool {
        let strokes: Vec<_> = strokes.into_iter().filter(|s| s.len() >= 2).collect();
        if strokes.is_empty() {
            return false;
        }
        self.record();
        if anchor.is_some() {
            self.state.anchor = anchor;
        }
        for points in strokes {
            self.state.strokes.push(Arc::new(Stroke { points }));
        }
        self.touch();
        true
    }

    /// Removes every stroke `remove` picks, as one action; the anchor goes with them.
    /// False if nothing was removed.
    pub fn remove_where(&mut self, remove: impl Fn(&Stroke) -> bool) -> bool {
        if !self.state.strokes.iter().any(|s| remove(s)) {
            return false;
        }
        self.record();
        self.state.strokes.retain(|s| !remove(s));
        self.state.anchor = None;
        self.touch();
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.state, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.state, next));
        true
    }

    /// Begins an eraser drag: everything erased until the next `begin_erase` is one
    /// undoable action. Nothing is recorded until something is actually erased.
    pub fn begin_erase(&mut self) -> EraseAction {
        EraseAction { recorded: false }
    }

    /// Removes the parts of all strokes within `radius` of `center` that lie on the
    /// same side of the surface (`center.normal`). With `whole` a touched stroke is
    /// removed entirely. Returns whether anything changed.
    pub fn erase(
        &mut self,
        action: &mut EraseAction,
        center: &SurfacePoint,
        radius: f32,
        whole: bool,
    ) -> bool {
        let touched = |p: &SurfacePoint| {
            p.mesh == center.mesh
                && math::distance(p.position, center.position) < radius
                // A stroke on the back of a thin wall is within reach but faces away.
                && math::dot(p.normal, center.normal) > 0.0
        };
        if !self
            .state
            .strokes
            .iter()
            .any(|s| s.points.iter().any(touched))
        {
            return false;
        }
        if !action.recorded {
            self.record();
            action.recorded = true;
        }
        let mut kept: Vec<Arc<Stroke>> = Vec::with_capacity(self.state.strokes.len());
        for stroke in &self.state.strokes {
            if !stroke.points.iter().any(touched) {
                kept.push(Arc::clone(stroke));
                continue;
            }
            if whole {
                continue;
            }
            // Cut exactly at the rim of the eraser: where a segment crosses it, the
            // remaining piece ends on the rim instead of at the last sample outside.
            let rim = |inside: &SurfacePoint, outside: &SurfacePoint| {
                let (mut lo, mut hi) = (0.0f32, 1.0f32);
                for _ in 0..16 {
                    let mid = (lo + hi) * 0.5;
                    let p = math::lerp(inside.position, outside.position, mid);
                    if math::distance(p, center.position) < radius {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                SurfacePoint {
                    position: math::lerp(inside.position, outside.position, hi),
                    ..*outside
                }
            };
            let mut piece: Vec<SurfacePoint> = Vec::new();
            for (i, point) in stroke.points.iter().enumerate() {
                if touched(point) {
                    if let Some(last) = piece.last().copied() {
                        piece.push(rim(point, &last));
                        if piece.len() >= 2 {
                            kept.push(Arc::new(Stroke {
                                points: std::mem::take(&mut piece),
                            }));
                        }
                        piece.clear();
                    }
                    continue;
                }
                if piece.is_empty() && i > 0 && touched(&stroke.points[i - 1]) {
                    piece.push(rim(&stroke.points[i - 1], point));
                }
                piece.push(*point);
            }
            if piece.len() >= 2 {
                kept.push(Arc::new(Stroke { points: piece }));
            }
        }
        self.state.strokes = kept;
        // After erasing, the old anchor may hang in the air; the next Shift-click must
        // not connect to it by surprise.
        self.state.anchor = None;
        self.touch();
        true
    }
}

pub struct EraseAction {
    recorded: bool,
}

/// Result of [`bake`].
#[derive(Default)]
pub struct Baked {
    /// Seam edges as pairs of point ids.
    pub edges: Vec<(u32, u32)>,
    /// Seam ends that end neither at another seam nor at an open border.
    pub open_ends: usize,
    /// Stroke segments that could not be routed along mesh edges.
    pub gaps: usize,
}

struct Reached {
    cost: f32,
    point: u32,
}

impl PartialEq for Reached {
    fn eq(&self, other: &Self) -> bool {
        self.cost == other.cost && self.point == other.point
    }
}

impl Eq for Reached {}

impl PartialOrd for Reached {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Reached {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then(other.point.cmp(&self.point))
    }
}

/// Point adjacency in compressed rows, plus which points lie on an open border.
struct Graph {
    offsets: Vec<u32>,
    neighbors: Vec<u32>,
    border: Vec<bool>,
}

impl Graph {
    fn new(mesh: &WorkMesh) -> Self {
        let sorted = mesh.sorted_half_edges();
        let mut degree = vec![0u32; mesh.points.len() + 1];
        let mut border = vec![false; mesh.points.len()];
        WorkMesh::for_each_edge(&sorted, |a, b, corners| {
            degree[a as usize + 1] += 1;
            degree[b as usize + 1] += 1;
            if mesh.edge_kind(corners, false) & BORDER != 0 {
                border[a as usize] = true;
                border[b as usize] = true;
            }
        });
        for i in 1..degree.len() {
            degree[i] += degree[i - 1];
        }
        let offsets = degree;
        let mut fill = offsets.clone();
        let mut neighbors = vec![0u32; *offsets.last().unwrap_or(&0) as usize];
        WorkMesh::for_each_edge(&sorted, |a, b, _| {
            neighbors[fill[a as usize] as usize] = b;
            fill[a as usize] += 1;
            neighbors[fill[b as usize] as usize] = a;
            fill[b as usize] += 1;
        });
        Self {
            offsets,
            neighbors,
            border,
        }
    }

    fn around(&self, point: u32) -> &[u32] {
        &self.neighbors
            [self.offsets[point as usize] as usize..self.offsets[point as usize + 1] as usize]
    }

    /// Cheapest edge path from `from` to `to` that stays close to the painted segment
    /// `a → b`: an edge costs its length plus twice its distance from the segment.
    fn route(&self, mesh: &WorkMesh, from: u32, to: u32, a: V3, b: V3) -> Option<Vec<u32>> {
        const LIMIT: usize = 200_000;
        let mut best: HashMap<u32, (f32, u32)> = HashMap::new();
        let mut queue = BinaryHeap::new();
        best.insert(from, (0.0, from));
        queue.push(Reached {
            cost: 0.0,
            point: from,
        });
        while let Some(Reached { cost, point }) = queue.pop() {
            if point == to {
                let mut path = vec![to];
                let mut at = to;
                while at != from {
                    at = best[&at].1;
                    path.push(at);
                }
                path.reverse();
                return Some(path);
            }
            if best.get(&point).is_some_and(|(known, _)| cost > *known) {
                continue;
            }
            if best.len() > LIMIT {
                return None;
            }
            let here = mesh.points[point as usize];
            for &next in self.around(point) {
                let there = mesh.points[next as usize];
                let middle = math::lerp(here, there, 0.5);
                let off = math::distance(middle, math::closest_on_segment(middle, a, b));
                let total = cost + math::distance(here, there) + 2.0 * off;
                if best.get(&next).is_none_or(|(known, _)| total < *known) {
                    best.insert(next, (total, point));
                    queue.push(Reached {
                        cost: total,
                        point: next,
                    });
                }
            }
        }
        None
    }
}

/// Turns the strokes on mesh `mesh_index` into seam edges of `mesh`.
///
/// Each stroke follows existing mesh edges as closely as they allow (the meshes this is
/// made for are dense). A stroke end within `snap` of another stroke — or of the far
/// part of its own, closing a loop — is connected to it, so lines need not be drawn to
/// the exact point.
pub fn bake(mesh: &WorkMesh, mesh_index: u32, strokes: &[Arc<Stroke>], snap: f32) -> Baked {
    let paths = joined_paths(mesh_index, strokes, snap);
    if paths.is_empty() {
        return Baked::default();
    }
    bake_paths(mesh, &paths, Baked::default())
}

/// The strokes on mesh `mesh_index` as point lists, with small gaps closed: a stroke
/// end within `snap` of another stroke — or of the far part of its own, closing a
/// loop — is extended to the nearest point of that stroke.
pub fn joined_paths(mesh_index: u32, strokes: &[Arc<Stroke>], snap: f32) -> Vec<Vec<SurfacePoint>> {
    let mut paths: Vec<Vec<SurfacePoint>> = strokes
        .iter()
        .filter(|s| s.points.first().is_some_and(|p| p.mesh == mesh_index))
        .map(|s| s.points.clone())
        .collect();
    // Close small gaps: extend each end to the nearest point of any stroke in reach.
    let originals = paths.clone();
    for (index, path) in paths.iter_mut().enumerate() {
        for at_end in [false, true] {
            let end = if at_end {
                path[path.len() - 1]
            } else {
                path[0]
            };
            let mut nearest: Option<(f32, SurfacePoint)> = None;
            for (other_index, other) in originals.iter().enumerate() {
                // Along its own stroke, only the part beyond the snap distance counts —
                // otherwise every end would "connect" to its direct neighbor.
                let mut walked = 0.0;
                let own: Vec<bool> = if other_index == index {
                    let order: Vec<usize> = if at_end {
                        (0..other.len()).rev().collect()
                    } else {
                        (0..other.len()).collect()
                    };
                    let mut far = vec![false; other.len()];
                    for pair in order.windows(2) {
                        walked += math::distance(other[pair[0]].position, other[pair[1]].position);
                        far[pair[1]] = walked > snap * 3.0;
                    }
                    far
                } else {
                    vec![true; other.len()]
                };
                for (point, allowed) in other.iter().zip(own) {
                    let d = math::distance(point.position, end.position);
                    if allowed && d < snap && nearest.is_none_or(|(best, _)| d < best) {
                        nearest = Some((d, *point));
                    }
                }
            }
            if let Some((d, target)) = nearest {
                if d > 0.0 {
                    if at_end {
                        path.push(target);
                    } else {
                        path.insert(0, target);
                    }
                }
            }
        }
    }

    paths
}

fn bake_paths(mesh: &WorkMesh, paths: &[Vec<SurfacePoint>], mut baked: Baked) -> Baked {
    let graph = Graph::new(mesh);
    let snap_vertex = |point: &SurfacePoint| -> u32 {
        let points = mesh.tri_points(point.tri as usize);
        let mut best = points[0];
        let mut best_distance = f32::INFINITY;
        for p in points {
            let d = math::distance(mesh.points[p as usize], point.position);
            if d < best_distance {
                best_distance = d;
                best = p;
            }
        }
        best
    };
    let mut edges: HashSet<u64> = HashSet::new();
    // How many stroke ends lie on each vertex.
    let mut ends: HashMap<u32, u32> = HashMap::new();
    for path in paths {
        for end in [&path[0], &path[path.len() - 1]] {
            *ends.entry(snap_vertex(end)).or_default() += 1;
        }
    }
    for path in paths {
        let mut previous = snap_vertex(&path[0]);
        let mut previous_position = path[0].position;
        for point in &path[1..] {
            let vertex = snap_vertex(point);
            if vertex != previous {
                match graph.route(mesh, previous, vertex, previous_position, point.position) {
                    Some(route) => {
                        for pair in route.windows(2) {
                            edges.insert(edge_key(pair[0], pair[1]));
                        }
                    }
                    None => baked.gaps += 1,
                }
            }
            previous = vertex;
            previous_position = point.position;
        }
    }

    let mut around: HashMap<u32, Vec<u32>> = HashMap::new();
    for key in &edges {
        let (a, b) = ((key >> 32) as u32, *key as u32);
        around.entry(a).or_default().push(b);
        around.entry(b).or_default().push(a);
    }
    // Where two strokes meet in a corner (a line continued from the anchor, a loop
    // closed on its start), both can run the last mesh edge to the corner. In the edge
    // set that is a single edge sticking out of the seam, and its tip would count as a
    // loose end although the strokes are connected. Only a tip where exactly one
    // stroke ends is a seam that ends freely; every other one is cut back.
    let mut tips: Vec<u32> = around
        .iter()
        .filter(|(_, next)| next.len() == 1)
        .map(|(point, _)| *point)
        .collect();
    while let Some(tip) = tips.pop() {
        if ends.get(&tip).copied().unwrap_or(0) == 1 || graph.border[tip as usize] {
            continue;
        }
        let Some(&[stem]) = around.get(&tip).map(Vec::as_slice) else {
            continue;
        };
        edges.remove(&edge_key(tip, stem));
        around.remove(&tip);
        if let Some(next) = around.get_mut(&stem) {
            next.retain(|&p| p != tip);
            if next.len() == 1 {
                tips.push(stem);
            }
        }
    }

    for key in &edges {
        baked.edges.push(((key >> 32) as u32, *key as u32));
    }
    baked.edges.sort_unstable();
    baked.open_ends = around
        .iter()
        .filter(|(point, next)| next.len() == 1 && !graph.border[**point as usize])
        .count();
    baked
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mesh::shapes;

    fn setup() -> (Vec<WorkMesh>, Picker) {
        let sources = vec![shapes::sphere(48, 64, 0.0)];
        let picker = Picker::build(&sources, &mut |_| true).unwrap();
        (sources, picker)
    }

    /// A camera on the +Z axis looking at the origin, orthographic-like framing.
    fn camera() -> Camera {
        camera_at(4.0)
    }

    /// The same camera `distance` away from the origin; far away is "zoomed out".
    pub(crate) fn camera_at(distance: f32) -> Camera {
        // Perspective with depth 0..1, looking down -Z.
        let (near, far, f) = (0.1f32, 100.0f32, 1.0 / (22.5f32.to_radians()).tan());
        let proj = [
            f,
            0.0,
            0.0,
            0.0, //
            0.0,
            f,
            0.0,
            0.0, //
            0.0,
            0.0,
            far / (near - far),
            -1.0, //
            0.0,
            0.0,
            near * far / (near - far),
            0.0,
        ];
        let view = [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, -distance, 1.0,
        ];
        let mut view_proj = [0.0f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                view_proj[col * 4 + row] =
                    (0..4).map(|k| proj[k * 4 + row] * view[col * 4 + k]).sum();
            }
        }
        Camera::new(view_proj, [800.0, 800.0], [0.0, 0.0, distance]).unwrap()
    }

    /// A height field facing the camera: the grid of `shapes::grid` stood up so that
    /// its height points along +Z. `lean` shifts every point sideways by its height —
    /// above 1 a step becomes an overhang that hides the ground behind it.
    fn relief(n: usize, lean: f32, height: impl Fn(f32) -> f32) -> (Vec<WorkMesh>, Picker) {
        let mut mesh = shapes::grid(n, |u, _| height(u), false);
        for p in &mut mesh.points {
            *p = [p[0] - 0.5 + lean * p[1], p[2] - 0.5, p[1]];
        }
        let sources = vec![mesh];
        let picker = Picker::build(&sources, &mut |_| true).unwrap();
        (sources, picker)
    }

    /// Largest distance between neighbors and largest distance of a chord's middle
    /// from the surface.
    fn chords(sources: &[WorkMesh], picker: &Picker, line: &[SurfacePoint]) -> (f32, f32) {
        let mut worst = (0.0f32, 0.0f32);
        for pair in line.windows(2) {
            let middle = math::lerp(pair[0].position, pair[1].position, 0.5);
            let on_surface = picker.nearest(sources, 0, middle).unwrap();
            worst.0 = worst
                .0
                .max(math::distance(pair[0].position, pair[1].position));
            worst.1 = worst.1.max(math::distance(on_surface.position, middle));
        }
        worst
    }

    #[test]
    fn long_line_from_far_away_stays_on_a_steep_hill() {
        // A hill 0.3 high and steeper than 70° on its flanks, seen from so far away
        // that one screen step (4 points) is 0.05 in space — a fifth of the hill.
        // Sampling at that step alone joins foot and flank by chords through the hill.
        let (sources, picker) = relief(240, 0.0, |u| 0.3 * (-((u - 0.5) / 0.1).powi(2)).exp());
        let camera = camera_at(12.0);
        assert!(camera.world_per_pixel([0.0; 3]) * LINE_STEP > 0.045);
        let from = camera.project([-0.4, 0.0, 0.0]).unwrap();
        let to = camera.project([0.4, 0.0, 0.0]).unwrap();
        let anchor = hit(&sources, &picker, &camera, from);
        let spacing = 0.01;
        let line = surface_line(&picker, &sources, &camera, &anchor, to, spacing, 0.01).unwrap();
        let (gap, off) = chords(&sources, &picker, &line);
        assert!(gap <= spacing * 1.001, "neighbors {gap} apart");
        assert!(off < 0.002, "a chord leaves the surface by {off}");
        // It went over the top instead of through.
        let top = line.iter().map(|p| p.position[2]).fold(0.0, f32::max);
        assert!(top > 0.29, "highest point {top}");
        assert!(line.len() > 100, "{} points", line.len());
        let end = line[line.len() - 1].position;
        assert!(math::distance(end, hit(&sources, &picker, &camera, to).position) < 1e-4);
    }

    #[test]
    fn long_line_refuses_a_drop_hidden_behind_an_edge() {
        // A ledge that leans over the ground behind it: from the camera the ledge and
        // the ground look adjacent, in space they are `drop` apart. The line across
        // must not join them by a chord through the air — however far away the camera
        // is, and so however large one screen step is in space.
        let ledge = |drop: f32| relief(100, 1.5, move |u| if u < 0.5 { drop } else { 0.0 });
        for distance in [4.0, 12.0, 30.0] {
            let (sources, picker) = ledge(0.1);
            let camera = camera_at(distance);
            let from = camera.project([-0.2, 0.0, 0.1]).unwrap();
            let to = camera.project([0.35, 0.0, 0.0]).unwrap();
            let anchor = hit(&sources, &picker, &camera, from);
            assert!((anchor.position[2] - 0.1).abs() < 1e-4);
            assert!(hit(&sources, &picker, &camera, to).position[2].abs() < 1e-4);
            assert_eq!(
                surface_line(&picker, &sources, &camera, &anchor, to, 0.01, 0.02),
                Err(LineError::Jump),
                "camera {distance} away"
            );
            // A freehand step is traced the same way.
            assert_eq!(
                trace(&picker, &sources, &camera, &anchor, to, 0.01, 0.02),
                Err(LineError::Jump)
            );
        }
        // A step lower than the thickness of the brush is a crease, not a gap.
        let (sources, picker) = ledge(0.015);
        let camera = camera_at(12.0);
        let from = camera.project([-0.2, 0.0, 0.015]).unwrap();
        let to = camera.project([0.35, 0.0, 0.0]).unwrap();
        let anchor = hit(&sources, &picker, &camera, from);
        assert!(surface_line(&picker, &sources, &camera, &anchor, to, 0.01, 0.02).is_ok());
    }

    #[test]
    fn mirrored_stroke_lies_on_the_other_side_and_undoes_with_its_original() {
        let (sources, picker) = setup();
        let camera = camera();
        // Right of the plane x = 0 (screen column 400).
        let points: Vec<SurfacePoint> = (0..20)
            .map(|i| hit(&sources, &picker, &camera, [430.0 + i as f32 * 4.0, 380.0]))
            .collect();
        let mirror = Mirror {
            axis: 0,
            offsets: vec![0.0],
            across_meshes: false,
        };
        let image = mirror.stroke(&picker, &sources, &points, 0.01).unwrap();
        assert_eq!(image.len(), points.len());
        for (original, image) in points.iter().zip(&image) {
            let expected = [
                -original.position[0],
                original.position[1],
                original.position[2],
            ];
            assert!(math::distance(image.position, expected) < 1e-3);
            assert!((math::length(image.position) - 1.0).abs() < 0.01);
            assert!(image.position[0] < 0.0 && image.normal[0] < 0.0);
        }
        // Searching all meshes for the image finds the same one.
        let across = Mirror {
            across_meshes: true,
            ..mirror.clone()
        };
        assert_eq!(
            across.stroke(&picker, &sources, &points, 0.01),
            Some(image.clone())
        );

        // A plane elsewhere: the image is still on the surface.
        let shifted = Mirror {
            offsets: vec![0.3],
            ..mirror.clone()
        };
        let moved = shifted.point(&picker, &sources, &points[0]).unwrap();
        assert!((math::length(moved.position) - 1.0).abs() < 0.01);
        let reflected = shifted.reflect(0, [0.5, 1.0, 2.0]);
        assert!(math::distance(reflected, [0.1, 1.0, 2.0]) < 1e-6);

        // A stroke in the plane is its own image and is not doubled.
        let on_plane: Vec<SurfacePoint> = (0..20)
            .map(|i| hit(&sources, &picker, &camera, [400.0, 330.0 + i as f32 * 4.0]))
            .collect();
        assert_eq!(mirror.stroke(&picker, &sources, &on_plane, 0.01), None);

        // Both sides are one action, and the anchor stays where the user painted.
        let mut canvas = Canvas::default();
        let anchor = points.last().copied();
        assert!(canvas.add_strokes(vec![points.clone(), image.clone()], anchor));
        assert_eq!(canvas.strokes().len(), 2);
        assert_eq!(canvas.anchor(), points.last());
        // The eraser works on both sides within one action as well.
        let center = points[10];
        let mut action = canvas.begin_erase();
        assert!(canvas.erase(&mut action, &center, 0.02, false));
        let center_image = mirror.point(&picker, &sources, &center).unwrap();
        assert!(canvas.erase(&mut action, &center_image, 0.02, false));
        assert_eq!(canvas.strokes().len(), 4);
        assert!(canvas.undo());
        assert_eq!(canvas.strokes().len(), 2);
        assert!(canvas.undo());
        assert!(canvas.strokes().is_empty());
        assert!(!canvas.add_strokes(vec![vec![points[0]]], None));
    }

    #[test]
    fn brush_ring_lies_on_the_surface() {
        let (sources, picker) = setup();
        let camera = camera();
        let center = hit(&sources, &picker, &camera, [430.0, 370.0]);
        let ring = surface_ring(&picker, &sources, &center, 0.3);
        assert_eq!(ring[0], ring[ring.len() - 1]);
        for point in &ring {
            // On the sphere, not 0.3²/2 below it like a flat ring would be.
            assert!((math::length(point.position) - 1.0).abs() < 0.005);
            let away = math::distance(point.position, center.position);
            assert!((away - 0.3).abs() < 0.02, "{away}");
        }
    }

    #[test]
    fn plane_section_is_a_closed_seam_around_the_mesh() {
        let (sources, _) = setup();
        let loops = plane_section(&sources[0], 0, &Plane::axis(0, 0.0), 0.02);
        assert_eq!(loops.len(), 1);
        let points = &loops[0];
        assert_eq!(points[0].position, points[points.len() - 1].position);
        assert!(points.iter().all(|p| p.position[0].abs() < 1e-5));
        let length = Stroke {
            points: points.clone(),
        }
        .length();
        assert!((length - std::f32::consts::TAU).abs() < 0.03, "{length}");
        // Thinned to the spacing, but no further than that.
        let (widest, _) = points.windows(2).fold((0.0f32, ()), |(w, ()), pair| {
            (
                w.max(math::distance(pair[0].position, pair[1].position)),
                (),
            )
        });
        assert!(
            points.len() < 320 && widest < 0.08,
            "{} points",
            points.len()
        );

        // Baked, it is a closed seam that cuts the sphere in two.
        let strokes = vec![Arc::new(Stroke {
            points: points.clone(),
        })];
        let baked = bake(&sources[0], 0, &strokes, 0.0);
        assert_eq!((baked.open_ends, baked.gaps), (0, 0));
        let mut topology = crate::charts::Topology::new(&sources[0], &baked.edges);
        let mut labels = Vec::new();
        let charts = crate::charts::user_charts(&sources[0], &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 2);

        // Another axis and a plane off the middle: a smaller circle.
        let ring = plane_section(&sources[0], 0, &Plane::axis(1, 0.5), 0.02);
        assert_eq!(ring.len(), 1);
        assert!(ring[0].iter().all(|p| (p.position[1] - 0.5).abs() < 1e-5));
        let length = Stroke {
            points: ring[0].clone(),
        }
        .length();
        assert!((length - std::f32::consts::TAU * 0.75f32.sqrt()).abs() < 0.03);
        assert!(plane_section(&sources[0], 0, &Plane::axis(2, 1.5), 0.02).is_empty());

        // An open mesh is cut from border to border: one piece, no loose end.
        let sheet = shapes::grid(10, |_, _| 0.0, false);
        let cut = plane_section(&sheet, 0, &Plane::axis(0, 0.55), 0.0);
        assert_eq!(cut.len(), 1);
        let (first, last) = (cut[0][0].position, cut[0][cut[0].len() - 1].position);
        assert!((first[2] - last[2]).abs() > 0.99, "{first:?} {last:?}");
        let strokes = vec![Arc::new(Stroke {
            points: cut[0].clone(),
        })];
        assert_eq!(bake(&sheet, 0, &strokes, 0.0).open_ends, 0);
        // Vertices exactly on the plane: still a single cut.
        assert_eq!(plane_section(&sheet, 0, &Plane::axis(0, 0.5), 0.0).len(), 1);
    }

    #[test]
    fn plane_section_follows_any_plane() {
        let (sources, _) = setup();
        // A tilted plane through the center: a great circle.
        let plane = Plane::through([0.0; 3], [1.0, 1.0, 0.0], [0.0, 0.3, 1.0]).unwrap();
        assert!((math::length(plane.normal) - 1.0).abs() < 1e-6);
        let loops = plane_section(&sources[0], 0, &plane, 0.02);
        assert_eq!(loops.len(), 1);
        let points = &loops[0];
        assert_eq!(points[0].position, points[points.len() - 1].position);
        assert!(points
            .iter()
            .all(|p| plane.distance(p.position).abs() < 1e-5));
        let length = Stroke {
            points: points.clone(),
        }
        .length();
        assert!((length - std::f32::consts::TAU).abs() < 0.03, "{length}");
        // Off the center the circle is smaller; beside the sphere there is no cut.
        let shifted = Plane {
            offset: 0.6,
            ..plane
        };
        let ring = plane_section(&sources[0], 0, &shifted, 0.02);
        assert_eq!(ring.len(), 1);
        let length = Stroke {
            points: ring[0].clone(),
        }
        .length();
        assert!(
            (length - std::f32::consts::TAU * 0.8).abs() < 0.03,
            "{length}"
        );
        let beside = Plane {
            offset: 1.2,
            ..plane
        };
        assert!(plane_section(&sources[0], 0, &beside, 0.02).is_empty());
        // The axis plane is the same plane as before the generalization, to the bit.
        let axis = Plane::axis(1, 0.25);
        assert_eq!(axis.distance([3.0, 0.75, -2.0]), 0.5);
        // Three points on a line span no plane.
        assert!(Plane::through([0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]).is_none());
    }

    /// Two unit spheres side by side, seen from far enough to have both in view.
    fn two_spheres() -> (Vec<WorkMesh>, Picker, Camera) {
        let mut sources = Vec::new();
        for x in [-1.5f32, 1.5] {
            let mut mesh = shapes::sphere(32, 48, 0.0);
            for p in &mut mesh.points {
                p[0] += x;
            }
            sources.push(mesh);
        }
        let picker = Picker::build(&sources, &mut |_| true).unwrap();
        (sources, picker, camera_at(8.0))
    }

    #[test]
    fn slice_cuts_all_the_way_around_what_the_line_crosses() {
        let (sources, picker) = setup();
        let camera = camera();
        // A slanted line through the middle of the view: its plane holds the eye and
        // the center of the sphere, the cut is a great circle — front and back.
        let cuts = slice(
            &picker,
            &sources,
            &camera,
            [300.0, 380.0],
            [500.0, 420.0],
            0.02,
        );
        assert_eq!(cuts.len(), 1);
        let points = &cuts[0];
        assert_eq!(points[0].position, points[points.len() - 1].position);
        let length = Stroke {
            points: points.clone(),
        }
        .length();
        assert!((length - std::f32::consts::TAU).abs() < 0.05, "{length}");
        assert!(points.iter().any(|p| p.position[2] < -0.9));
        assert!(points.iter().any(|p| p.position[2] > 0.9));
        // The cut lies in the plane of eye and line: its points project onto the line.
        for p in points.iter().filter(|p| p.position[2] > 0.3) {
            let pixel = camera.project(p.position).unwrap();
            let off = math::distance_to_segment_2d(pixel, [0.0, 320.0], [800.0, 480.0]);
            assert!(off < 0.5, "{off}");
        }
        // Baked, it divides the sphere like any closed seam.
        let strokes = vec![Arc::new(Stroke {
            points: points.clone(),
        })];
        let baked = bake(&sources[0], 0, &strokes, 0.0);
        assert_eq!((baked.open_ends, baked.gaps), (0, 0));

        // A click is not a line, and a line over nothing cuts nothing.
        assert!(slice(
            &picker,
            &sources,
            &camera,
            [400.0, 400.0],
            [402.0, 401.0],
            0.02
        )
        .is_empty());
        assert!(slice(&picker, &sources, &camera, [20.0, 20.0], [90.0, 30.0], 0.02).is_empty());
    }

    /// The preview must not walk the meshes: it is the visible part of the cut only,
    /// and it lies where the cut will be.
    #[test]
    fn slice_preview_is_the_visible_part_of_the_cut() {
        let (sources, picker, camera) = two_spheres();
        // A little off the middle of the view: there the rays would run exactly along
        // the edges of the equator.
        let (from, to) = ([60.0, 407.0], [740.0, 407.0]);
        let preview = slice_preview(&picker, &sources, &camera, from, to);
        // One piece per sphere, none across the gap between them.
        assert_eq!(preview.len(), 2);
        assert_ne!(preview[0][0].mesh, preview[1][0].mesh);
        for piece in &preview {
            let widest = piece
                .windows(2)
                .map(|pair| math::distance(pair[0].position, pair[1].position))
                .fold(0.0, f32::max);
            assert!(widest < 0.5, "{widest}");
            // Front side only.
            assert!(piece.iter().all(|p| p.position[2] > 0.0));
        }
        // Every preview point lies on the cut the release makes.
        let cuts = slice(&picker, &sources, &camera, from, to, 0.0);
        for point in preview.iter().flatten() {
            let nearest = cuts
                .iter()
                .flatten()
                .filter(|p| p.mesh == point.mesh)
                .map(|p| math::distance(p.position, point.position))
                .fold(f32::INFINITY, f32::min);
            assert!(nearest < 0.08, "{nearest}");
        }
        // The number of rays does not grow with the line or the mesh.
        assert!(preview.iter().map(Vec::len).sum::<usize>() <= 257);
        assert!(slice_preview(&picker, &sources, &camera, from, [62.0, 401.0]).is_empty());
        assert!(slice_preview(&picker, &sources, &camera, [380.0, 60.0], [420.0, 60.0]).is_empty());
    }

    #[test]
    fn slice_leaves_alone_what_the_line_does_not_touch() {
        let (sources, mut picker, camera) = two_spheres();
        // Both spheres lie in the plane of a level line through the middle of the
        // view; a line over the left one cuts only that.
        let left = slice(
            &picker,
            &sources,
            &camera,
            [150.0, 400.0],
            [300.0, 400.0],
            0.02,
        );
        assert_eq!(left.len(), 1);
        assert!(left[0].iter().all(|p| p.mesh == 0));
        // A line that starts and ends in the open and crosses both cuts both.
        let both = slice(
            &picker,
            &sources,
            &camera,
            [60.0, 400.0],
            [740.0, 400.0],
            0.02,
        );
        assert_eq!(both.len(), 2);
        assert_ne!(both[0][0].mesh, both[1][0].mesh);
        // A hidden mesh is not cut, and lets the line through.
        picker.set_visible(|mesh| mesh != 0);
        let shown = slice(
            &picker,
            &sources,
            &camera,
            [60.0, 400.0],
            [740.0, 400.0],
            0.02,
        );
        assert_eq!(shown.len(), 1);
        assert!(shown[0].iter().all(|p| p.mesh == 1));
    }

    #[test]
    fn shift_line_snaps_to_the_end_of_a_seam_and_closes_the_loop() {
        let (sources, picker) = setup();
        let camera = camera();
        let (spacing, thickness, radius) = (0.02, 0.01, 0.05);
        let corner = |pixel| hit(&sources, &picker, &camera, pixel);
        let mut canvas = Canvas::default();
        let a = corner([350.0, 350.0]);
        for target in [[450.0, 350.0], [400.0, 440.0]] {
            let anchor = canvas.anchor().copied().unwrap_or(a);
            let line = surface_line(
                &picker, &sources, &camera, &anchor, target, spacing, thickness,
            )
            .unwrap();
            canvas.add_stroke(line);
        }
        let anchor = *canvas.anchor().unwrap();

        // The pointer is near the start of the first line, not on it.
        let pointer = corner([355.0, 353.0]);
        let apart = math::distance(pointer.position, a.position);
        assert!(apart > 0.01 && apart < radius);
        let end = snap_to_end(canvas.strokes(), &pointer, radius, Some(anchor.position));
        assert_eq!(end, Some(a));
        // Out of reach nothing is offered, and never the anchor itself.
        assert_eq!(
            snap_to_end(canvas.strokes(), &pointer, apart * 0.5, None),
            None
        );
        assert_eq!(
            snap_to_end(canvas.strokes(), &anchor, 0.001, Some(anchor.position)),
            None
        );
        // An end on the far side of the surface is not one to snap to.
        let behind = SurfacePoint {
            normal: math::scale(pointer.normal, -1.0),
            ..pointer
        };
        assert_eq!(snap_to_end(canvas.strokes(), &behind, radius, None), None);

        let closing =
            line_to_end(&picker, &sources, &camera, &anchor, &a, spacing, thickness).unwrap();
        assert_eq!(closing[0], anchor);
        assert_eq!(closing[closing.len() - 1], a);
        canvas.add_stroke(closing);

        // Without any snapping in the bake the three lines are one closed seam.
        let baked = bake(&sources[0], 0, canvas.strokes(), 0.0);
        assert_eq!((baked.open_ends, baked.gaps), (0, 0));
        let mut topology = crate::charts::Topology::new(&sources[0], &baked.edges);
        let mut labels = Vec::new();
        let charts = crate::charts::user_charts(&sources[0], &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 2);

        // An end that is hidden from this view cannot be snapped to.
        let hidden = SurfacePoint {
            position: [0.0, 0.0, -1.0],
            normal: [0.0, 0.0, -1.0],
            ..a
        };
        assert!(
            line_to_end(&picker, &sources, &camera, &anchor, &hidden, spacing, thickness).is_none()
        );
    }

    fn hit(
        sources: &[WorkMesh],
        picker: &Picker,
        camera: &Camera,
        pixel: [f32; 2],
    ) -> SurfacePoint {
        let (origin, direction) = camera.ray(pixel);
        picker.raycast(sources, origin, direction).expect("surface")
    }

    #[test]
    fn camera_rays_and_projection_agree() {
        let camera = camera();
        let (origin, direction) = camera.ray([400.0, 400.0]);
        assert!(
            math::distance(direction, [0.0, 0.0, -1.0]) < 1e-4,
            "{direction:?}"
        );
        assert!((origin[2] - 3.9).abs() < 1e-3);
        let pixel = camera.project([0.5, 0.25, 0.0]).unwrap();
        let (origin, direction) = camera.ray(pixel);
        // The ray through that pixel passes the point again.
        let t = (0.0 - origin[2]) / direction[2];
        let back = math::add(origin, math::scale(direction, t));
        assert!(math::distance(back, [0.5, 0.25, 0.0]) < 1e-3, "{back:?}");
        assert!(camera.project([0.0, 0.0, 10.0]).is_none());
    }

    #[test]
    fn shift_line_follows_the_visible_surface() {
        let (sources, picker) = setup();
        let camera = camera();
        let anchor = hit(&sources, &picker, &camera, [300.0, 400.0]);
        let line = surface_line(
            &picker,
            &sources,
            &camera,
            &anchor,
            [500.0, 400.0],
            0.02,
            0.01,
        )
        .unwrap();
        assert!(line.len() > 20);
        for point in &line {
            // On the unit sphere, on the side facing the camera, on the screen row.
            assert!((math::length(point.position) - 1.0).abs() < 0.01);
            assert!(point.position[2] > 0.0);
            assert!(point.position[1].abs() < 0.01);
        }
        let end = line[line.len() - 1].position;
        let expected = hit(&sources, &picker, &camera, [500.0, 400.0]).position;
        assert!(math::distance(end, expected) < 1e-4);
    }

    #[test]
    fn shift_line_refuses_to_leave_the_surface_or_start_hidden() {
        let (sources, picker) = setup();
        let camera = camera();
        let anchor = hit(&sources, &picker, &camera, [300.0, 400.0]);
        // Far outside the silhouette of the sphere: refused, either because the line
        // leaves the mesh or because it gets too steep at the rim just before.
        assert!(matches!(
            surface_line(
                &picker,
                &sources,
                &camera,
                &anchor,
                [790.0, 400.0],
                0.02,
                0.01
            ),
            Err(LineError::LeavesSurface | LineError::Jump)
        ));
        // An anchor on the far side is hidden behind the near side.
        let hidden = SurfacePoint {
            position: [0.0, 0.0, -1.0],
            normal: [0.0, 0.0, -1.0],
            ..anchor
        };
        assert_eq!(
            surface_line(
                &picker,
                &sources,
                &camera,
                &hidden,
                [450.0, 400.0],
                0.02,
                0.01
            ),
            Err(LineError::AnchorHidden)
        );
    }

    #[test]
    fn line_never_jumps_between_parts() {
        // Two spheres behind each other from the camera's point of view would look
        // connected on screen; a line from one to the other must fail.
        let mut far = shapes::sphere(24, 32, 0.0);
        for p in &mut far.points {
            *p = [p[0] * 0.5 + 2.2, p[1] * 0.5, p[2] * 0.5 - 3.0];
        }
        let sources = vec![shapes::sphere(24, 32, 0.0), far];
        let picker = Picker::build(&sources, &mut |_| true).unwrap();
        let camera = camera();
        let anchor = hit(&sources, &picker, &camera, [450.0, 400.0]);
        assert_eq!(anchor.mesh, 0);
        let target = camera.project([2.2, 0.0, -2.5]).unwrap();
        assert_eq!(hit(&sources, &picker, &camera, target).mesh, 1);
        assert_eq!(
            surface_line(&picker, &sources, &camera, &anchor, target, 0.02, 0.01),
            Err(LineError::Jump)
        );
    }

    #[test]
    fn smoothing_calms_jitter_and_stays_on_the_surface() {
        let (sources, picker) = setup();
        let camera = camera();
        let raw: Vec<SurfacePoint> = (0..60)
            .map(|i| {
                let jitter = if i % 2 == 0 { 6.0 } else { -6.0 };
                hit(
                    &sources,
                    &picker,
                    &camera,
                    [250.0 + i as f32 * 5.0, 400.0 + jitter],
                )
            })
            .collect();
        let wobble = |points: &[SurfacePoint]| {
            points
                .iter()
                .map(|p| p.position[1].abs())
                .fold(0.0, f32::max)
        };
        let smoothed = smooth(&picker, &sources, &raw, 1.0, 0.0);
        assert_eq!(smoothed.len(), raw.len());
        // The ends are fixed and pull their neighbors along; in between it is calm.
        assert!(wobble(&smoothed[6..54]) < wobble(&raw) * 0.05);
        for p in &smoothed {
            assert!((math::length(p.position) - 1.0).abs() < 0.01);
        }
        assert_eq!(smoothed[0], raw[0]);
        assert_eq!(smoothed[59], raw[59]);
        // Strength 0 only thins out.
        let thinned = smooth(&picker, &sources, &raw, 0.0, 0.05);
        assert!(thinned.len() < raw.len() && thinned.len() > 5);
        assert_eq!(thinned[thinned.len() - 1], raw[59]);
    }

    fn stroke_along(
        sources: &[WorkMesh],
        picker: &Picker,
        camera: &Camera,
        y: f32,
    ) -> Vec<SurfacePoint> {
        (0..41)
            .map(|i| hit(sources, picker, camera, [300.0 + i as f32 * 5.0, y]))
            .collect()
    }

    /// Two spheres behind each other on the view axis; the camera sees the near one.
    fn stacked() -> (Vec<WorkMesh>, Picker) {
        let mut near = shapes::sphere(24, 32, 0.0);
        for p in &mut near.points {
            p[2] += 2.0;
        }
        let sources = vec![shapes::sphere(24, 32, 0.0), near];
        let picker = Picker::build(&sources, &mut |_| true).unwrap();
        (sources, picker)
    }

    #[test]
    fn hidden_meshes_do_not_shield_seams_from_the_tools() {
        let (sources, mut picker) = stacked();
        let (origin, direction) = ([0.0, 0.0, 10.0], [0.0, 0.0, -1.0]);
        let mut canvas = Canvas::default();
        // A seam on the far sphere, right under the cursor.
        let point = |x: f32| picker.nearest(&sources, 0, [x, 0.0, 1.0]).expect("surface");
        canvas.add_stroke(vec![point(-0.05), point(0.0), point(0.05)]);

        // With the near sphere in the way the ray ends on it: nothing to erase there.
        let blocked = picker.raycast(&sources, origin, direction).expect("hit");
        assert_eq!(blocked.mesh, 1);
        let mut action = canvas.begin_erase();
        assert!(!canvas.erase(&mut action, &blocked, 0.2, true));

        // Hidden, it lets the ray through to what the viewport shows.
        picker.set_visible(|mesh| mesh == 0);
        let hit = picker.raycast(&sources, origin, direction).expect("hit");
        assert_eq!(hit.mesh, 0);
        assert!((hit.position[2] - 1.0).abs() < 1e-2);
        assert_eq!(
            picker
                .nearest_any(&sources, [0.0, 0.0, 2.4])
                .map(|p| p.mesh),
            Some(0)
        );
        assert!(canvas.erase(&mut action, &hit, 0.2, true));
        assert!(canvas.strokes().is_empty());

        picker.set_visible(|_| false);
        assert!(picker.raycast(&sources, origin, direction).is_none());
    }

    #[test]
    fn removing_strokes_is_one_undoable_action() {
        let point = |mesh: u32, x: f32| SurfacePoint {
            position: [x, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            mesh,
            tri: 0,
        };
        let mut canvas = Canvas::default();
        canvas.add_stroke(vec![point(0, 0.0), point(0, 1.0)]);
        canvas.add_stroke(vec![point(1, 0.0), point(1, 1.0)]);
        let before = canvas.revision();
        let on = |mesh: u32| move |s: &Stroke| s.points[0].mesh == mesh;
        assert!(!canvas.remove_where(on(7)));
        assert_eq!(canvas.revision(), before);
        assert!(canvas.remove_where(on(0)));
        assert_eq!(canvas.strokes().len(), 1);
        assert_eq!(canvas.strokes()[0].points[0].mesh, 1);
        assert!(canvas.anchor().is_none() && canvas.revision() != before);
        assert!(canvas.undo());
        assert_eq!((canvas.strokes().len(), canvas.revision()), (2, before));
    }

    #[test]
    fn eraser_splits_a_stroke_and_spares_the_back_side() {
        let (sources, picker) = setup();
        let camera = camera();
        let mut canvas = Canvas::default();
        canvas.add_stroke(stroke_along(&sources, &picker, &camera, 400.0));
        // The same stroke on the back of the sphere.
        let back: Vec<SurfacePoint> = canvas.strokes()[0]
            .points
            .iter()
            .map(|p| SurfacePoint {
                position: [p.position[0], p.position[1], -p.position[2]],
                normal: [p.normal[0], p.normal[1], -p.normal[2]],
                ..*p
            })
            .collect();
        canvas.add_stroke(back);
        let length_before = canvas.strokes()[0].length();

        let center = hit(&sources, &picker, &camera, [400.0, 400.0]);
        let mut action = canvas.begin_erase();
        // Large enough to reach through the sphere? No — but a radius of 2.5 would;
        // the normal test is what protects the back stroke.
        assert!(canvas.erase(&mut action, &center, 0.1, false));
        assert_eq!(
            canvas.strokes().len(),
            3,
            "front stroke split in two, back kept"
        );
        let front: f32 = canvas
            .strokes()
            .iter()
            .take(3)
            .map(|s| s.length())
            .sum::<f32>();
        // Exactly the diameter of the eraser is missing from the front stroke.
        let removed = length_before * 2.0 - front;
        assert!((removed - 0.2).abs() < 0.02, "removed {removed}");
        assert!(canvas.anchor().is_none());

        let mut action = canvas.begin_erase();
        assert!(canvas.erase(&mut action, &center, 2.5, true));
        assert_eq!(canvas.strokes().len(), 1, "only the back stroke is left");
        assert!(canvas.strokes()[0].points[0].position[2] < 0.0);
        assert!(!canvas.erase(&mut action, &center, 0.01, false));
    }

    #[test]
    fn undo_and_redo_restore_strokes_splits_and_anchor() {
        let (sources, picker) = setup();
        let camera = camera();
        let mut canvas = Canvas::default();
        let first = stroke_along(&sources, &picker, &camera, 380.0);
        let second = stroke_along(&sources, &picker, &camera, 420.0);
        canvas.add_stroke(first.clone());
        canvas.add_stroke(second.clone());
        assert_eq!(canvas.anchor(), second.last());

        // One eraser drag over both strokes is one action.
        let mut action = canvas.begin_erase();
        for y in [380.0, 420.0] {
            let center = hit(&sources, &picker, &camera, [400.0, y]);
            canvas.erase(&mut action, &center, 0.05, false);
        }
        assert_eq!(canvas.strokes().len(), 4);
        assert!(canvas.undo());
        assert_eq!(canvas.strokes().len(), 2);
        assert_eq!(canvas.anchor(), second.last());
        assert!(canvas.undo());
        assert_eq!(canvas.strokes().len(), 1);
        assert_eq!(canvas.anchor(), first.last());
        assert!(canvas.redo() && canvas.redo());
        assert_eq!(canvas.strokes().len(), 4);
        assert!(!canvas.redo());

        // A new action after an undo drops the redo branch.
        assert!(canvas.undo());
        canvas.add_stroke(first);
        assert!(!canvas.can_redo());
        // Setting only the anchor is undoable but does not make the seams "changed".
        let revision = canvas.revision();
        canvas.set_anchor(second[3]);
        assert_eq!(canvas.revision(), revision);
        assert!(canvas.undo());
        assert_ne!(canvas.anchor(), Some(&second[3]));
        // Undoing a stroke brings back the revision of the strokes before it.
        assert!(canvas.undo());
        assert_ne!(canvas.revision(), revision);
        assert!(canvas.redo());
        assert_eq!(canvas.revision(), revision);
    }

    #[test]
    fn baked_stroke_is_one_connected_edge_path_near_the_line() {
        let (sources, picker) = setup();
        let camera = camera();
        let points = stroke_along(&sources, &picker, &camera, 400.0);
        let strokes = vec![Arc::new(Stroke {
            points: points.clone(),
        })];
        let baked = bake(&sources[0], 0, &strokes, 0.02);
        assert_eq!(baked.gaps, 0);
        assert_eq!(baked.open_ends, 2);
        // A single path: two ends, every other vertex used exactly twice.
        let mut degree: HashMap<u32, u32> = HashMap::new();
        for &(a, b) in &baked.edges {
            *degree.entry(a).or_default() += 1;
            *degree.entry(b).or_default() += 1;
        }
        assert_eq!(degree.values().filter(|&&d| d == 1).count(), 2);
        assert!(degree.values().all(|&d| d <= 2), "the seam must not branch");
        // Every seam vertex is within about one mesh edge of the painted line (y = 0).
        let edge = std::f32::consts::PI / 48.0;
        for point in degree.keys() {
            let p = sources[0].points[*point as usize];
            assert!(p[1].abs() < edge * 1.5, "seam strays to y = {}", p[1]);
        }
    }

    #[test]
    fn a_loop_drawn_almost_closed_is_closed_by_the_bake() {
        let (sources, picker) = setup();
        let camera = camera();
        // A circle on screen that stops 12° short of its start.
        let points: Vec<SurfacePoint> = (0..=58)
            .map(|i| {
                let angle = (i as f32 * 6.0).to_radians();
                hit(
                    &sources,
                    &picker,
                    &camera,
                    [400.0 + 80.0 * angle.cos(), 400.0 + 80.0 * angle.sin()],
                )
            })
            .collect();
        let gap = math::distance(points[0].position, points[58].position);
        let strokes = vec![Arc::new(Stroke { points })];
        let open = bake(&sources[0], 0, &strokes, gap * 0.5);
        assert_eq!(open.open_ends, 2);
        let closed = bake(&sources[0], 0, &strokes, gap * 1.5);
        assert_eq!(closed.open_ends, 0);

        // The closed loop cuts the sphere into exactly two islands.
        let mut topology = crate::charts::Topology::new(&sources[0], &closed.edges);
        let mut labels = Vec::new();
        let charts = crate::charts::user_charts(&sources[0], &mut topology, &mut labels, 8);
        assert_eq!(charts.len(), 2);
    }
}
