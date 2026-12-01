//! The LOD workspace of one loaded file: the immutable source meshes, the seams, and
//! the results of the two generation stages with what they were built from. Results
//! are only ever replaced by a complete new result; a cancelled or failed job leaves
//! the previous one in place.

use std::time::Instant;

use meshinspector_plugin::{language, tr, Language};

use crate::cut;
use crate::math::{self, V3};
use crate::mesh::{WorkMesh, SEAM};
use crate::mirror::{self, MirrorPlane};
use crate::paint::{Canvas, Picker};
use crate::simplify::{self, SeamMode};
use crate::uvgen::{self, UvError, UvReport, UvSettings};
use crate::validate::{self, Validation};

/// What identifies the source a workspace belongs to. Cheap enough for the panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fingerprint {
    pub path: String,
    pub meshes: u32,
    pub vertices: u64,
    pub indices: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UvParams {
    /// Keep the UVs of the file instead of generating new ones.
    pub use_existing: bool,
    pub auto_complete: bool,
    pub cone_angle: f32,
    pub max_distortion: f32,
    pub padding_px: f32,
    /// Index into [`TEXTURE_SIZES`].
    pub texture: u32,
}

pub const TEXTURE_SIZES: [u32; 4] = [1024, 2048, 4096, 8192];

impl Default for UvParams {
    fn default() -> Self {
        Self {
            use_existing: false,
            // Seams are painted; automatic cuts are an explicit choice of the user.
            auto_complete: false,
            cone_angle: 66.0,
            max_distortion: 2.0,
            padding_px: 4.0,
            texture: 1,
        }
    }
}

impl UvParams {
    pub fn texture_size(&self) -> u32 {
        TEXTURE_SIZES[(self.texture as usize).min(TEXTURE_SIZES.len() - 1)]
    }

    fn settings(&self) -> UvSettings {
        UvSettings {
            auto_complete: self.auto_complete,
            cone_angle: self.cone_angle,
            max_distortion: self.max_distortion,
            padding_px: self.padding_px,
            texture_size: self.texture_size(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LowParams {
    /// Triangles of the lowpoly, summed over all meshes.
    pub target: i32,
    /// Percent of the bounding-box diagonal.
    pub max_error: f32,
    pub silhouette: f32,
    pub normal: f32,
    pub uv_weight: f32,
    /// 0 = soft (slide along the seam), 1 = hard (locked).
    pub seam_mode: u32,
    pub seam_weight: f32,
    pub boundary_weight: f32,
    pub protect_materials: bool,
    /// How far an island border may move in UV space, in texels of the UV texture.
    pub border_tolerance_px: f32,
    /// Reduce one half and mirror it, so both sides of the plane are the same lowpoly.
    pub mirror: bool,
    /// 0 = X, 1 = Y, 2 = Z: the axis the mirror plane is perpendicular to.
    pub mirror_axis: u32,
    /// Where the plane is, see [`PLANES`].
    pub mirror_plane: u32,
    /// 0 = the side with the larger coordinates is kept and mirrored, 1 = the other.
    pub mirror_side: u32,
    /// How far the two sides may differ for the mesh to count as symmetric, in
    /// percent of the bounding-box diagonal of the scene.
    pub mirror_tolerance: f32,
}

/// Mirror axes as the panel names them.
pub const AXES: [&str; 3] = ["X", "Y", "Z"];
/// The mirror axis that is preselected wherever one can be chosen: the sculpts of this
/// pipeline are symmetric about Z.
pub const DEFAULT_AXIS: u32 = 2;
/// Places of a mirror plane as the panel names them, in the current language:
/// 0 = middle of each mesh's bounding box, 1 = middle of the scene, 2 = origin.
pub fn planes() -> [&'static str; 3] {
    [
        tr("middle of the mesh", "Mitte des Meshes"),
        tr("middle of the scene", "Mitte der Szene"),
        tr("origin", "Ursprung"),
    ]
}

impl Default for LowParams {
    fn default() -> Self {
        Self {
            target: 10_000,
            max_error: 1.0,
            silhouette: 0.3,
            normal: 0.3,
            uv_weight: 1.0,
            seam_mode: 0,
            seam_weight: 0.5,
            boundary_weight: 1.0,
            protect_materials: true,
            // Half the default padding: two neighbors moving towards each other
            // still do not touch.
            border_tolerance_px: 2.0,
            mirror: false,
            mirror_axis: DEFAULT_AXIS,
            mirror_plane: 0,
            mirror_side: 0,
            mirror_tolerance: 2.0,
        }
    }
}

impl LowParams {
    fn settings(&self, texture_size: u32) -> simplify::Settings {
        simplify::Settings {
            max_error: self.max_error.max(0.0) / 100.0,
            uv_weight: self.uv_weight,
            normal_preservation: self.normal,
            silhouette: self.silhouette,
            seam_mode: if self.seam_mode == 1 {
                SeamMode::Locked
            } else {
                SeamMode::AlongSeam
            },
            seam_weight: self.seam_weight,
            boundary_weight: self.boundary_weight,
            protect_materials: self.protect_materials,
            uv_border_tolerance: self.border_tolerance_px.max(0.0) / texture_size.max(1) as f32,
        }
    }
}

/// The UV stage. Results are kept per mesh: a run only works on the meshes that are
/// visible, the others keep what an earlier run made for them (or stay without UVs).
pub struct UvStage {
    /// Per source mesh: the mesh with UVs, split along all island borders; `None` =
    /// no UVs generated for it yet.
    pub meshes: Vec<Option<WorkMesh>>,
    /// Reports of all meshes that have generated UVs (none when the file's UVs are kept).
    pub reports: Vec<UvReport>,
    mesh_reports: Vec<Option<UvReport>>,
    /// Per mesh: what its strokes looked like when its UVs were made.
    signatures: Vec<u64>,
    /// Per mesh: the run that made its UVs. The lowpoly remembers it.
    pub mesh_serial: Vec<u64>,
    pub islands: usize,
    /// Per source mesh: its island borders as line segments, for the viewport overlay.
    pub border_lines: Vec<Vec<[V3; 2]>>,
    /// Painted seam ends that reach neither another seam nor an open border (last run).
    pub open_ends: usize,
    /// Stroke pieces that could not be routed along mesh edges (last run).
    pub gaps: usize,
    pub params: UvParams,
    /// Counts the runs; changes whenever anything in this stage changed.
    pub serial: u64,
    pub seconds: f32,
}

impl UvStage {
    pub fn mesh_count(&self) -> usize {
        self.meshes.iter().flatten().count()
    }
}

/// What the reduction made of one mesh.
pub struct LowPart {
    pub mesh: WorkMesh,
    pub error: f32,
    pub stopped_early: bool,
    pub validation: Validation,
    /// [`UvStage::mesh_serial`] of the UVs it was reduced from.
    uv_serial: u64,
}

/// The lowpoly: exactly one reduced mesh per source mesh, kept per mesh like the UVs.
/// Further LOD levels are not made here — that is the job of the Unreal LOD batcher
/// that takes this as its source.
pub struct LowStage {
    /// Per source mesh; `None` = no lowpoly for it yet.
    pub parts: Vec<Option<LowPart>>,
    /// Sums over all parts.
    pub triangles: usize,
    /// Largest collapse error, in scene units.
    pub error: f32,
    /// The target was not reached: error limit or protected lines stopped the reduction.
    pub stopped_early: bool,
    pub validation: Validation,
    pub params: LowParams,
    pub seconds: f32,
}

impl LowStage {
    pub fn mesh_count(&self) -> usize {
        self.parts.iter().flatten().count()
    }

    /// Recomputes the sums after parts changed.
    fn summarize(&mut self) {
        self.triangles = 0;
        self.error = 0.0;
        self.stopped_early = false;
        self.validation = Validation::default();
        let mut first = true;
        for part in self.parts.iter().flatten() {
            self.triangles += part.mesh.tris.len();
            self.error = self.error.max(part.error);
            self.stopped_early |= part.stopped_early;
            if first {
                self.validation = part.validation.clone();
                first = false;
            } else {
                self.validation.merge(&part.validation);
            }
        }
    }
}

pub struct Workspace {
    pub fingerprint: Fingerprint,
    pub sources: Vec<WorkMesh>,
    pub material_names: Vec<String>,
    pub triangles: usize,
    pub has_uv: bool,
    /// Bounding-box diagonal of all sources; brush sizes are relative to it.
    pub diagonal: f32,
    /// Bounding box (min, max) of every source mesh; mirror planes go through the middle.
    pub bounds: Vec<(V3, V3)>,
    /// The painted seams with their edit history.
    pub canvas: Canvas,
    /// Ray casts for painting; built on demand, the first time a tool is used.
    pub picker: Option<Picker>,
    pub uv: Option<UvStage>,
    pub low: Option<LowStage>,
    next_serial: u64,
}

pub const LOW_VARIANT: &str = "Lowpoly";
pub const UV_VARIANT: &str = "UV";

pub enum StageError {
    Cancelled,
    Message(String),
}

impl Workspace {
    pub fn new(
        fingerprint: Fingerprint,
        sources: Vec<WorkMesh>,
        material_names: Vec<String>,
    ) -> Self {
        let triangles = sources.iter().map(|m| m.tris.len()).sum();
        let has_uv = !sources.is_empty() && sources.iter().all(|m| m.has_uv);
        let bounds: Vec<(V3, V3)> = sources.iter().map(|m| math::bounds(&m.points)).collect();
        let all_points: Vec<V3> = bounds.iter().flat_map(|(min, max)| [*min, *max]).collect();
        let diagonal = math::diagonal(&all_points);
        Self {
            fingerprint,
            sources,
            material_names,
            triangles,
            has_uv,
            diagonal,
            bounds,
            canvas: Canvas::default(),
            picker: None,
            uv: None,
            low: None,
            next_serial: 1,
        }
    }

    /// Bounding box of all sources together.
    pub fn scene_bounds(&self) -> (V3, V3) {
        let corners: Vec<V3> = self
            .bounds
            .iter()
            .flat_map(|(min, max)| [*min, *max])
            .collect();
        math::bounds(&corners)
    }

    /// Position of a mirror plane perpendicular to `axis` for every mesh; `place` is
    /// an index into [`PLANES`]. Sculpts rarely sit at the origin, so the first choice
    /// is the middle of the mesh's own bounding box.
    pub fn plane_offsets(&self, axis: usize, place: u32) -> Vec<f32> {
        let axis = axis.min(2);
        let (scene_min, scene_max) = self.scene_bounds();
        self.bounds
            .iter()
            .map(|(min, max)| match place {
                0 => (min[axis] + max[axis]) * 0.5,
                1 => (scene_min[axis] + scene_max[axis]) * 0.5,
                _ => 0.0,
            })
            .collect()
    }

    /// Identifies the strokes painted on one mesh. Painting on another mesh does not
    /// change it, so results of meshes that were not touched stay current.
    fn stroke_signature(&self, mesh: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for stroke in self.canvas.strokes() {
            if stroke
                .points
                .first()
                .is_some_and(|p| p.mesh as usize == mesh)
            {
                stroke.points.len().hash(&mut hasher);
                for point in &stroke.points {
                    point.position.map(f32::to_bits).hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    }

    /// True if mesh `index` has UVs that still match its strokes and `params`.
    fn uv_current(&self, uv: &UvStage, index: usize, params: &UvParams) -> bool {
        uv.meshes[index].is_some()
            && uv.params == *params
            && (params.use_existing || uv.signatures[index] == self.stroke_signature(index))
    }

    /// Mesh `index` has UVs and they still match its seams and `params`. Only then do
    /// its island borders show where the seams are.
    pub fn uv_mesh_current(&self, index: usize, params: &UvParams) -> bool {
        self.uv
            .as_ref()
            .is_some_and(|uv| index < uv.meshes.len() && self.uv_current(uv, index, params))
    }

    /// The UVs of at least one mesh no longer match its seams or the settings.
    pub fn uv_stale(&self, params: &UvParams) -> bool {
        self.uv.as_ref().is_some_and(|uv| {
            (0..uv.meshes.len())
                .any(|index| uv.meshes[index].is_some() && !self.uv_current(uv, index, params))
        })
    }

    pub fn low_stale(&self, uv_params: &UvParams, params: &LowParams) -> bool {
        self.low.as_ref().is_some_and(|low| {
            low.params != *params
                || self.uv_stale(uv_params)
                || low.parts.iter().enumerate().any(|(index, part)| {
                    part.as_ref().is_some_and(|part| {
                        self.uv
                            .as_ref()
                            .is_none_or(|uv| uv.mesh_serial[index] != part.uv_serial)
                    })
                })
        })
    }

    /// Generates UVs for the meshes `visible` says are shown: bakes their strokes into
    /// seam edges (ends within `snap` of another stroke are joined), then cuts, flattens
    /// and packs. Hidden meshes keep the UVs of an earlier run as long as those are
    /// still current. `progress(fraction, label)` returns false to cancel.
    pub fn build_uv(
        &mut self,
        params: &UvParams,
        snap: f32,
        visible: &dyn Fn(usize) -> bool,
        progress: &mut dyn FnMut(f32, &str) -> bool,
    ) -> Result<(), StageError> {
        let started = Instant::now();
        let count = self.sources.len();
        if !(0..count).any(visible) {
            return Err(StageError::Message(
                tr(
                    "No mesh is visible — hidden meshes are not processed",
                    "Kein Mesh ist sichtbar — ausgeblendete Meshes werden nicht verarbeitet",
                )
                .to_owned(),
            ));
        }
        let serial = self.next_serial;
        let (mut open_ends, mut gaps) = (0, 0);
        let mut problems: Vec<String> = Vec::new();
        let mut made: Vec<Option<(WorkMesh, Option<UvReport>)>> =
            (0..count).map(|_| None).collect();
        let total: usize = (0..count)
            .filter(|i| visible(*i))
            .map(|i| self.sources[i].tris.len())
            .sum();
        let total = total.max(1) as f32;
        let mut done = 0usize;
        for (index, source) in self.sources.iter().enumerate() {
            if !visible(index) {
                continue;
            }
            let share = source.tris.len() as f32 / total;
            let base = done as f32 / total;
            if params.use_existing {
                if !progress(
                    base,
                    tr("Taking over existing UVs", "Vorhandene UVs übernehmen"),
                ) {
                    return Err(StageError::Cancelled);
                }
                made[index] = Some((source.clone(), None));
            } else {
                if !progress(
                    base,
                    tr(
                        "Transferring seams to the mesh",
                        "Seams auf das Mesh übertragen",
                    ),
                ) {
                    return Err(StageError::Cancelled);
                }
                // The seam is cut into a copy of the mesh, exactly along the strokes;
                // following existing edges would make it as jagged as the decimation.
                let (cut_mesh, baked) = cut::cut(source, index as u32, self.canvas.strokes(), snap);
                let source = &cut_mesh;
                open_ends += baked.open_ends;
                gaps += baked.gaps;
                let mut local =
                    |fraction: f32, label: &str| progress(base + fraction * share, label);
                match uvgen::generate(source, &baked.edges, &params.settings(), &mut local) {
                    Ok(result) => made[index] = Some((result.mesh, Some(result.report))),
                    Err(UvError::Cancelled) => return Err(StageError::Cancelled),
                    // Keep going: the user should learn about every mesh that needs
                    // seams in one run, not one mesh per attempt.
                    Err(UvError::NeedsSeams(found)) => {
                        problems.extend(found.iter().map(|p| format!("{}: {p}", source.name)));
                    }
                }
            }
            done += source.tris.len();
        }
        if !problems.is_empty() {
            const SHOWN: usize = 3;
            let mut text = format!(
                "{} {} — {}",
                problems.len(),
                tr("islands need seams", "Inseln brauchen Seams"),
                problems[..problems.len().min(SHOWN)].join("; ")
            );
            if problems.len() > SHOWN {
                let (and, more) = (tr("and", "und"), tr("more", "weitere"));
                text += &format!("; … {and} {} {more}", problems.len() - SHOWN);
            }
            return Err(StageError::Message(text));
        }

        // Everything succeeded: only now replace what is there. Meshes that were not
        // part of this run keep their result if it is still current.
        let previous = self.uv.take();
        let mut stage = UvStage {
            meshes: (0..count).map(|_| None).collect(),
            reports: Vec::new(),
            mesh_reports: (0..count).map(|_| None).collect(),
            signatures: vec![0; count],
            mesh_serial: vec![0; count],
            islands: 0,
            border_lines: vec![Vec::new(); count],
            open_ends,
            gaps,
            params: params.clone(),
            serial,
            seconds: 0.0,
        };
        if let Some(mut previous) = previous {
            for index in 0..count {
                if made[index].is_none() && self.uv_current(&previous, index, params) {
                    stage.meshes[index] = previous.meshes[index].take();
                    stage.mesh_reports[index] = previous.mesh_reports[index].take();
                    stage.signatures[index] = previous.signatures[index];
                    stage.mesh_serial[index] = previous.mesh_serial[index];
                }
            }
        }
        for (index, result) in made.into_iter().enumerate() {
            if let Some((mesh, report)) = result {
                stage.meshes[index] = Some(mesh);
                stage.mesh_reports[index] = report;
                stage.signatures[index] = self.stroke_signature(index);
                stage.mesh_serial[index] = serial;
            }
        }
        stage.reports = stage.mesh_reports.iter().flatten().cloned().collect();
        for (index, mesh) in stage.meshes.iter().enumerate() {
            let Some(mesh) = mesh else {
                continue;
            };
            stage.islands += validate::uv_state(mesh).islands;
            for edge in mesh.feature_edges(false) {
                if edge.kind & SEAM != 0 {
                    stage.border_lines[index]
                        .push([mesh.points[edge.a as usize], mesh.points[edge.b as usize]]);
                }
            }
        }
        stage.seconds = started.elapsed().as_secs_f32();
        self.next_serial += 1;
        self.uv = Some(stage);
        Ok(())
    }

    /// Reduces the meshes `visible` says are shown, from their UV meshes. Hidden meshes
    /// keep the lowpoly of an earlier run as long as it is still current.
    pub fn build_low(
        &mut self,
        params: &LowParams,
        visible: &dyn Fn(usize) -> bool,
        progress: &mut dyn FnMut(f32, &str) -> bool,
    ) -> Result<(), StageError> {
        let started = Instant::now();
        let Some(uv) = &self.uv else {
            return Err(StageError::Message(
                tr("Generate UVs first", "Zuerst UVs erzeugen").to_owned(),
            ));
        };
        let count = self.sources.len();
        let work: Vec<usize> = (0..count)
            .filter(|i| visible(*i) && uv.meshes[*i].is_some())
            .collect();
        if work.is_empty() {
            return Err(StageError::Message(
                tr(
                    "No visible mesh has a UV map — generate UVs for the visible meshes first",
                    "Kein sichtbares Mesh hat eine UV-Map — zuerst UVs für die sichtbaren Meshes \
                     erzeugen",
                )
                .to_owned(),
            ));
        }
        let settings = params.settings(uv.params.texture_size());
        let total: usize = work.iter().map(|i| self.sources[*i].tris.len()).sum();
        let total = total.max(1) as f32;
        // The target counts for what this run works on: with one mesh visible, that
        // mesh gets all of it; several visible meshes share it by their size.
        let share_of_target = params.target.max(1) as f32 / total;
        let axis = (params.mirror_axis as usize).min(2);
        let offsets = self.plane_offsets(axis, params.mirror_plane);
        let padding = uv.params.padding_px.max(0.0) / uv.params.texture_size().max(1) as f32;
        let mut made: Vec<Option<LowPart>> = (0..count).map(|_| None).collect();
        let mut done = 0usize;
        for &index in &work {
            let Some(mesh) = &uv.meshes[index] else {
                continue;
            };
            let share = mesh.tris.len() as f32 / total;
            let base = done as f32 / total;
            let source_tris = self.sources[index].tris.len() as f32;
            let target = ((source_tris * share_of_target).round() as usize).max(4);
            // With the mirror, one half is reduced to half the target; its image
            // brings the other half of the triangles.
            let mut mirrored = None;
            if params.mirror {
                if !progress(
                    base,
                    tr(
                        "Splitting at the mirror plane",
                        "An der Spiegelebene teilen",
                    ),
                ) {
                    return Err(StageError::Cancelled);
                }
                let (min, max) = self.bounds[index];
                let plane = MirrorPlane::new(
                    axis,
                    offsets[index],
                    params.mirror_side == 0,
                    math::distance(min, max),
                );
                let name = &self.sources[index].name;
                let Some(half) = mirror::half(mesh, &plane) else {
                    let place = planes()[(params.mirror_plane as usize).min(2)];
                    return Err(StageError::Message(match language() {
                        Language::En => format!(
                            "Mirror: the mirror plane ({}, {place}) does not cut \"{name}\" — \
                             change axis or plane, hide the mesh or turn mirror off",
                            AXES[axis],
                        ),
                        Language::De => format!(
                            "Mirror: Die Spiegelebene ({}, {place}) schneidet „{name}“ nicht — \
                             Achse oder Ebene ändern, das Mesh ausblenden oder Mirror ausschalten",
                            AXES[axis],
                        ),
                    }));
                };
                let found = mirror::asymmetry(mesh, &plane);
                let allowed = self.diagonal * params.mirror_tolerance.max(0.0) / 100.0;
                if found > allowed {
                    return Err(StageError::Message(match language() {
                        Language::En => format!(
                            "Mirror: \"{name}\" is not symmetric about the {} plane — the sides \
                             differ by {found:.4}, {allowed:.4} is allowed (scene units). \
                             Change axis or plane, raise the tolerance or turn mirror off",
                            AXES[axis]
                        ),
                        Language::De => format!(
                            "Mirror: „{name}“ ist an der {}-Ebene nicht symmetrisch — die Seiten \
                             weichen um {found:.4} ab, erlaubt sind {allowed:.4} \
                             (Szeneneinheiten). Achse oder Ebene ändern, die Toleranz erhöhen \
                             oder Mirror ausschalten",
                            AXES[axis]
                        ),
                    }));
                }
                mirrored = Some((half, plane));
            }
            let (input, input_target) = match &mirrored {
                Some((half, _)) => (half, (target / 2).max(2)),
                None => (mesh, target),
            };
            let mut reduce = |fraction: f32| {
                progress(base + fraction * share * 0.8, tr("Reducing", "Reduzieren"))
            };
            let Some(mut lods) = simplify::simplify(input, &settings, &[input_target], &mut reduce)
            else {
                return Err(StageError::Cancelled);
            };
            if !progress(
                base + share * 0.8,
                tr("Checking the result", "Ergebnis prüfen"),
            ) {
                return Err(StageError::Cancelled);
            }
            let lod = lods.remove(0);
            let (result, validation) = match &mirrored {
                Some((half, plane)) => {
                    // Both get the same new UV layout, so the check compares like
                    // with like: the mirrored highpoly half against the mirrored result.
                    let layout = half.has_uv.then(|| mirror::Layout::new(half, padding));
                    let unfolded = mirror::unfold(half, plane, layout.as_ref())
                        .zip(mirror::unfold(&lod.mesh, plane, layout.as_ref()));
                    let Some((reference, result)) = unfolded else {
                        let name = &self.sources[index].name;
                        return Err(StageError::Message(match language() {
                            Language::En => {
                                format!(
                                    "Mirror: the UV islands of \"{name}\" could not be mirrored"
                                )
                            }
                            Language::De => {
                                format!(
                                    "Mirror: Die UV-Inseln von „{name}“ ließen sich nicht spiegeln"
                                )
                            }
                        }));
                    };
                    let mut validation = validate::compare(&reference, &result);
                    // The surface is measured against the real highpoly: this is where
                    // a side that differs from the mirrored one shows.
                    (
                        validation.surface_deviation_max,
                        validation.surface_deviation_rms,
                    ) = validate::surface_deviation(mesh, &result);
                    (result, validation)
                }
                None => {
                    let validation = validate::compare(mesh, &lod.mesh);
                    (lod.mesh, validation)
                }
            };
            made[index] = Some(LowPart {
                validation,
                error: lod.error,
                stopped_early: lod.stopped_early,
                mesh: result,
                uv_serial: uv.mesh_serial[index],
            });
            done += mesh.tris.len();
        }

        let previous = self.low.take();
        let mut stage = LowStage {
            parts: (0..count).map(|_| None).collect(),
            triangles: 0,
            error: 0.0,
            stopped_early: false,
            validation: Validation::default(),
            params: params.clone(),
            seconds: 0.0,
        };
        if let Some(mut previous) = previous {
            if previous.params == *params {
                for index in 0..count {
                    let current = previous.parts[index]
                        .as_ref()
                        .is_some_and(|part| part.uv_serial == uv.mesh_serial[index]);
                    if made[index].is_none() && current {
                        stage.parts[index] = previous.parts[index].take();
                    }
                }
            }
        }
        for (index, part) in made.into_iter().enumerate() {
            if part.is_some() {
                stage.parts[index] = part;
            }
        }
        stage.summarize();
        stage.seconds = started.elapsed().as_secs_f32();
        self.low = Some(stage);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;

    fn auto() -> UvParams {
        UvParams {
            auto_complete: true,
            ..UvParams::default()
        }
    }

    /// Two points are enough to count as a stroke for the revision.
    fn any_stroke() -> Vec<crate::paint::SurfacePoint> {
        let point = |x: f32| crate::paint::SurfacePoint {
            position: [x, 1.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            mesh: 0,
            tri: 0,
        };
        vec![point(0.0), point(0.1)]
    }

    fn workspace() -> Workspace {
        Workspace::new(
            Fingerprint::default(),
            vec![shapes::sphere(32, 48, 0.03), shapes::sphere(16, 24, 0.0)],
            vec!["M".to_owned()],
        )
    }

    #[test]
    fn stages_build_on_each_other_and_report_stale_results() {
        let mut ws = workspace();
        let uv_params = auto();
        let low_params = LowParams {
            target: 600,
            max_error: 100.0,
            // This test is about the stages, not about how far borders may move.
            border_tolerance_px: 10_000.0,
            ..LowParams::default()
        };
        assert!(matches!(
            ws.build_low(&low_params, &|_| true, &mut |_, _| true),
            Err(StageError::Message(_))
        ));
        assert!(ws
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        assert!(ws
            .build_low(&low_params, &|_| true, &mut |_, _| true)
            .is_ok());
        assert!(!ws.uv_stale(&uv_params) && !ws.low_stale(&uv_params, &low_params));

        let low = ws.low.as_ref().unwrap();
        assert!(low.triangles <= 608, "{}", low.triangles);
        assert_eq!(low.mesh_count(), 2);
        assert!(
            low.validation.problems().is_empty(),
            "{:?}",
            low.validation.problems()
        );
        assert_eq!(
            low.validation.uv_after.islands,
            ws.uv.as_ref().unwrap().islands
        );

        // New seams make both stages stale; new reduction settings only the second.
        ws.canvas.add_stroke(any_stroke());
        assert!(ws.uv_stale(&uv_params) && ws.low_stale(&uv_params, &low_params));
        // Undoing the stroke makes the results current again.
        assert!(ws.canvas.undo());
        let other = LowParams {
            target: 300,
            ..low_params.clone()
        };
        assert!(!ws.uv_stale(&uv_params) && ws.low_stale(&uv_params, &other));
        // Rebuilding the UVs invalidates a lowpoly built from the previous ones.
        assert!(ws
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        assert!(ws.low_stale(&uv_params, &low_params));
    }

    #[test]
    fn a_cancelled_stage_keeps_the_previous_result() {
        let mut ws = workspace();
        let uv_params = auto();
        assert!(ws
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        let serial = ws.uv.as_ref().unwrap().serial;
        let cancelled = ws.build_uv(&uv_params, 0.0, &|_| true, &mut |fraction, _| {
            fraction < 0.3
        });
        assert!(matches!(cancelled, Err(StageError::Cancelled)));
        assert_eq!(ws.uv.as_ref().unwrap().serial, serial);

        let low_params = LowParams {
            target: 400,
            max_error: 100.0,
            ..LowParams::default()
        };
        assert!(ws
            .build_low(&low_params, &|_| true, &mut |_, _| true)
            .is_ok());
        let cancelled = ws.build_low(&low_params, &|_| true, &mut |fraction, _| fraction < 0.3);
        assert!(matches!(cancelled, Err(StageError::Cancelled)));
        assert_eq!(ws.low.as_ref().unwrap().mesh_count(), 2);
    }

    #[test]
    fn strict_mode_reports_which_mesh_needs_seams() {
        let mut ws = workspace();
        let strict = UvParams::default();
        assert!(!strict.auto_complete);
        match ws.build_uv(&strict, 0.0, &|_| true, &mut |_, _| true) {
            Err(StageError::Message(text)) => {
                assert!(
                    text.starts_with("2 islands") && text.contains("sphere"),
                    "{text}"
                )
            }
            _ => panic!("expected a message"),
        }
        assert!(ws.uv.is_none());
    }

    /// Point 2.7 of the user's list: only visible meshes are processed, and working on
    /// one mesh does not throw away what was made for another.
    #[test]
    fn hidden_meshes_are_skipped_and_keep_earlier_results() {
        let mut ws = workspace();
        let uv_params = auto();
        let low_params = LowParams {
            target: 600,
            max_error: 100.0,
            ..LowParams::default()
        };
        let all = |_: usize| true;
        let first = |index: usize| index == 0;
        let second = |index: usize| index == 1;
        let none = |_: usize| false;

        assert!(matches!(
            ws.build_uv(&uv_params, 0.0, &none, &mut |_, _| true),
            Err(StageError::Message(_))
        ));
        // Only the first mesh is visible: only it gets UVs and a lowpoly.
        assert!(ws
            .build_uv(&uv_params, 0.0, &first, &mut |_, _| true)
            .is_ok());
        let uv = ws.uv.as_ref().unwrap();
        assert!(uv.meshes[0].is_some() && uv.meshes[1].is_none());
        // The second mesh is visible now but has no UVs yet.
        assert!(matches!(
            ws.build_low(&low_params, &second, &mut |_, _| true),
            Err(StageError::Message(_))
        ));
        assert!(ws.build_low(&low_params, &all, &mut |_, _| true).is_ok());
        let low = ws.low.as_ref().unwrap();
        assert!(low.parts[0].is_some() && low.parts[1].is_none());
        let first_triangles = low.triangles;

        // Now the other mesh: the first one keeps its UVs and its lowpoly.
        assert!(ws
            .build_uv(&uv_params, 0.0, &second, &mut |_, _| true)
            .is_ok());
        assert_eq!(ws.uv.as_ref().unwrap().mesh_count(), 2);
        assert!(!ws.low_stale(&uv_params, &low_params));
        assert!(ws.build_low(&low_params, &second, &mut |_, _| true).is_ok());
        let low = ws.low.as_ref().unwrap();
        assert_eq!(low.mesh_count(), 2);
        assert!(low.triangles > first_triangles);
        assert_eq!(
            low.parts[0].as_ref().unwrap().mesh.tris.len(),
            first_triangles
        );
        assert!(low.validation.problems().is_empty());

        // A stroke on the second mesh makes only that mesh's results stale: rebuilding
        // with just the first mesh visible must not keep the outdated UVs of the second.
        let mut stroke = any_stroke();
        for point in &mut stroke {
            point.mesh = 1;
        }
        ws.canvas.add_stroke(stroke);
        assert!(ws.uv_stale(&uv_params));
        assert!(ws
            .build_uv(&uv_params, 0.0, &first, &mut |_, _| true)
            .is_ok());
        let uv = ws.uv.as_ref().unwrap();
        assert!(uv.meshes[0].is_some() && uv.meshes[1].is_none());
        assert!(!ws.uv_stale(&uv_params));
    }

    /// Point 1 of the user's list: with the mirror, both sides of the plane are the
    /// same lowpoly — welded, with correct winding, and with UVs of their own.
    #[test]
    fn mirrored_lowpoly_is_one_closed_symmetric_mesh() {
        let mut ws = workspace();
        let uv_params = auto();
        assert!(ws
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        let plain = LowParams {
            target: 600,
            max_error: 100.0,
            border_tolerance_px: 10_000.0,
            ..LowParams::default()
        };
        let mirrored = LowParams {
            mirror: true,
            ..plain.clone()
        };
        assert_eq!(mirrored.mirror_axis, 2);
        assert!(ws.build_low(&plain, &|_| true, &mut |_, _| true).is_ok());
        // Switching the mirror on outdates the lowpoly.
        assert!(!ws.low_stale(&uv_params, &plain) && ws.low_stale(&uv_params, &mirrored));
        assert!(ws.build_low(&mirrored, &|_| true, &mut |_, _| true).is_ok());
        assert!(!ws.low_stale(&uv_params, &mirrored));

        let low = ws.low.as_ref().unwrap();
        // The target counts for the whole mesh, both halves together.
        assert!(low.triangles <= 608, "{}", low.triangles);
        assert!(low.triangles > 300, "{}", low.triangles);
        assert!(
            low.validation.problems().is_empty(),
            "{:?}",
            low.validation.problems()
        );
        assert_eq!(low.validation.open_edges_after, 0);
        assert_eq!(low.validation.uv_after.flipped, 0);
        assert_eq!(low.validation.uv_after.out_of_range, 0);
        // Measured against the real highpoly, the surface stays close.
        assert!(low.validation.surface_deviation_max < 0.2);
        for part in low.parts.iter().flatten() {
            let mesh = &part.mesh;
            assert_eq!(mesh.tris.len() % 2, 0);
            let key = |p: V3| p.map(|c| (c + 0.0).to_bits());
            let all: std::collections::HashSet<_> = mesh.points.iter().map(|p| key(*p)).collect();
            let middle = ws.plane_offsets(2, 0)[0];
            assert!(mesh.points.iter().all(|p| all.contains(&key([
                p[0],
                p[1],
                2.0 * middle - p[2]
            ]))));
            // Outward winding and normals on both sides.
            for tri in 0..mesh.tris.len() {
                let [a, b, c] = mesh.tri_positions(tri);
                let center = math::scale(math::add(math::add(a, b), c), 1.0 / 3.0);
                assert!(math::dot(math::tri_normal(a, b, c), center) > 0.0);
                for wedge in mesh.tris[tri] {
                    assert!(math::dot(mesh.wedge_normal[wedge as usize], center) > 0.0);
                }
            }
        }
    }

    #[test]
    fn mirror_refuses_what_it_cannot_mirror_and_keeps_the_previous_lowpoly() {
        let mut ws = workspace();
        let uv_params = auto();
        assert!(ws
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        let plain = LowParams {
            target: 600,
            max_error: 100.0,
            ..LowParams::default()
        };
        assert!(ws.build_low(&plain, &|_| true, &mut |_, _| true).is_ok());
        let triangles = ws.low.as_ref().unwrap().triangles;

        // The bumps of the first sphere are symmetric about Z, not about X.
        let about_x = LowParams {
            mirror: true,
            mirror_axis: 0,
            mirror_tolerance: 0.5,
            ..plain.clone()
        };
        match ws.build_low(&about_x, &|_| true, &mut |_, _| true) {
            Err(StageError::Message(text)) => {
                assert!(
                    text.contains("not symmetric") && text.contains("sphere"),
                    "{text}"
                )
            }
            _ => panic!("expected a message"),
        }
        // A wider tolerance accepts the same mesh.
        let lenient = LowParams {
            mirror_tolerance: 20.0,
            ..about_x.clone()
        };
        assert!(ws.build_low(&lenient, &|_| true, &mut |_, _| true).is_ok());
        assert!(ws.build_low(&plain, &|_| true, &mut |_, _| true).is_ok());

        // A plane beside the mesh: nothing to mirror.
        let mut moved = shapes::sphere(16, 24, 0.0);
        for p in &mut moved.points {
            p[2] += 5.0;
        }
        let mut apart = Workspace::new(Fingerprint::default(), vec![moved], Vec::new());
        assert!(apart
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        let at_origin = LowParams {
            mirror: true,
            mirror_plane: 2,
            ..plain.clone()
        };
        match apart.build_low(&at_origin, &|_| true, &mut |_, _| true) {
            Err(StageError::Message(text)) => {
                assert!(
                    text.contains("does not cut") && text.contains("origin"),
                    "{text}"
                )
            }
            _ => panic!("expected a message"),
        }
        assert!(apart.low.is_none());
        // The failed runs left the last good lowpoly of the first workspace alone.
        assert_eq!(ws.low.as_ref().unwrap().triangles, triangles);
    }

    #[test]
    fn island_borders_only_count_while_the_seams_they_came_from_exist() {
        let mut ws = workspace();
        let uv_params = auto();
        ws.canvas.add_stroke(any_stroke());
        assert!(ws
            .build_uv(&uv_params, 0.0, &|_| true, &mut |_, _| true)
            .is_ok());
        let uv = ws.uv.as_ref().unwrap();
        assert_eq!(uv.border_lines.len(), 2);
        assert!(uv.border_lines.iter().all(|lines| !lines.is_empty()));
        assert!(ws.uv_mesh_current(0, &uv_params) && ws.uv_mesh_current(1, &uv_params));

        // Erasing the seam of the first mesh outdates its borders and only those; the
        // overlay must stop drawing them, or the erased seam would seem to stay.
        let center = any_stroke()[0];
        let mut action = ws.canvas.begin_erase();
        assert!(ws.canvas.erase(&mut action, &center, 1.0, true));
        assert!(ws.canvas.strokes().is_empty());
        assert!(!ws.uv_mesh_current(0, &uv_params) && ws.uv_mesh_current(1, &uv_params));
        assert!(ws.uv_stale(&uv_params));
        // Undo brings the seam back and with it the validity of the UVs; redo and
        // "Alle Seams löschen" outdate them again.
        assert!(ws.canvas.undo());
        assert!(ws.uv_mesh_current(0, &uv_params) && !ws.uv_stale(&uv_params));
        assert!(ws.canvas.redo());
        assert!(!ws.uv_mesh_current(0, &uv_params));
        assert!(ws.canvas.undo());
        assert!(ws.canvas.remove_where(|_| true));
        assert!(!ws.uv_mesh_current(0, &uv_params) && ws.uv_mesh_current(1, &uv_params));
        // Out of range and without a stage: never current.
        assert!(!ws.uv_mesh_current(5, &uv_params));
        assert!(!workspace().uv_mesh_current(0, &uv_params));
    }
}
