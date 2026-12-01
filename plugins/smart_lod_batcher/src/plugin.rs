//! The plugin itself: panel (main thread, cheap) and jobs (background thread).
//!
//! The panel edits parameters, handles the seam tools and reads results. Painting is
//! cheap by construction — a few ray casts against a BVH per frame, strokes are short
//! point lists — so it runs in the panel. Everything that walks whole meshes (reading
//! the source, building the BVH, baking seams, UVs, reduction, validation, export)
//! runs in `run`, reports progress and can be cancelled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use meshinspector_plugin::{
    modifiers, tr, Job, LineVertex, MeshData, Plugin, Scene, Section, Ui, Viewport, KEY_COMMA,
    KEY_ESCAPE, KEY_PERIOD,
};

use crate::export;
use crate::math::{self, V3};
use crate::mesh::{SectionRange, WorkMesh};
use crate::paint::{self, Camera, EraseAction, Picker, SurfacePoint};
use crate::workspace::{
    planes, Fingerprint, LowParams, StageError, UvParams, Workspace, AXES, DEFAULT_AXIS,
    LOW_VARIANT, TEXTURE_SIZES, UV_VARIANT,
};

const ACTION_UV: u32 = 1;
const ACTION_LOW: u32 = 2;
const ACTION_ALL: u32 = 3;
const ACTION_EXPORT: u32 = 4;
/// Reads the source and builds the ray-cast structure for painting.
const ACTION_PREPARE: u32 = 5;
/// Cuts the selected meshes with the mirror plane and adds the cut as seams.
const ACTION_PLANE_SEAM: u32 = 6;

const FORMATS: [(&str, &str); 2] = [("FBX (ASCII)", "fbx"), ("Wavefront OBJ", "obj")];

/// Seams are green, like everything else the tools draw: the viewer outlines and tints
/// a selected mesh in orange, and an orange seam along its silhouette is lost in that.
const STROKE: [f32; 4] = [0.35, 1.0, 0.1, 1.0];
const STROKE_BAND: [f32; 4] = [0.35, 1.0, 0.1, 0.35];
/// A seam is drawn this many screen pixels wide. The host draws hairlines, so the width
/// comes from parallel lines one pixel apart.
const STROKE_PIXELS: usize = 3;
/// The pixel size the seam width is built from follows the zoom in steps of this
/// factor: the overlay is only rebuilt when the zoom has changed noticeably.
const ZOOM_STEP: f32 = 1.25;
const LIVE: [f32; 4] = [1.0, 0.9, 0.2, 1.0];
const INVALID: [f32; 4] = [1.0, 0.15, 0.15, 1.0];
/// The brush and what belongs to it (cursor ring, the line it is about to draw, the
/// end it snaps to) is green: the viewer marks hover and selection in white and
/// orange, and a ring in one of those colors is lost on a selected mesh.
const BRUSH: [f32; 4] = [0.2, 1.0, 0.3, 1.0];
const PLANE: [f32; 4] = [0.55, 0.8, 0.6, 0.45];
const ISLAND: [f32; 4] = [0.2, 0.85, 1.0, 1.0];

/// Limits of the brush width in percent of the scene size, for slider and hotkeys.
const WIDTH_MIN: f32 = 0.1;
const WIDTH_MAX: f32 = 10.0;
/// One press of `,` or `.` changes the width by this factor.
const WIDTH_STEP: f32 = 1.25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Tool {
    #[default]
    None,
    Brush,
    Eraser,
    /// A straight line across the view becomes a seam all the way around the mesh.
    Slice,
}

/// Settings of the seam tools. Sizes are percent of the scene's bounding-box diagonal,
/// so the defaults fit a jewel as well as a building; the panel shows scene units too.
#[derive(Clone, Debug)]
struct Brush {
    width: f32,
    thickness: f32,
    smoothing: f32,
    erase_whole: bool,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            width: 1.0,
            thickness: 0.5,
            smoothing: 0.5,
            erase_whole: false,
        }
    }
}

/// The brush width after one press of the grow or shrink key.
fn step_width(width: f32, grow: bool) -> f32 {
    let stepped = if grow {
        width * WIDTH_STEP
    } else {
        width / WIDTH_STEP
    };
    stepped.clamp(WIDTH_MIN, WIDTH_MAX)
}

/// Mirror mode: where the plane is. The same plane is used for the seam on the plane.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MirrorSettings {
    enabled: bool,
    /// 0 = X, 1 = Y, 2 = Z: the axis the plane is perpendicular to.
    axis: u32,
    /// 0 = middle of each mesh's bounding box, 1 = middle of the scene, 2 = origin.
    plane: u32,
}

impl Default for MirrorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            axis: DEFAULT_AXIS,
            plane: 0,
        }
    }
}

impl MirrorSettings {
    /// Sculpts rarely sit at the origin, so the default plane goes through the middle
    /// of the bounding box of the mesh that is painted on.
    fn plane(&self, ws: &Workspace) -> paint::Mirror {
        let axis = (self.axis as usize).min(2);
        paint::Mirror {
            axis,
            offsets: ws.plane_offsets(axis, self.plane),
            across_meshes: self.plane != 0,
        }
    }
}

/// Meshes an action on "the selection" applies to. One place, so a multi-selection of
/// the host only has to be read here.
fn selected_meshes(scene: &Scene) -> Vec<u32> {
    scene.selected_meshes()
}

/// The mirror image of a stroke if the mirror mode is on and the image is not the
/// stroke itself.
fn mirror_image(
    mirror: &Option<paint::Mirror>,
    ws: &Workspace,
    points: &[SurfacePoint],
    merge: f32,
) -> Option<Vec<SurfacePoint>> {
    mirror
        .as_ref()?
        .stroke(ws.picker.as_ref()?, &ws.sources, points, merge)
}

/// Outline of the mirror plane where it passes the box `bounds`.
fn plane_outline(mirror: &paint::Mirror, mesh: u32, bounds: (V3, V3)) -> [V3; 4] {
    let (u, v) = ((mirror.axis + 1) % 3, (mirror.axis + 2) % 3);
    let corner = |high_u: bool, high_v: bool| {
        let mut point = [0.0; 3];
        point[mirror.axis] = mirror.offset(mesh);
        point[u] = if high_u { bounds.1[u] } else { bounds.0[u] };
        point[v] = if high_v { bounds.1[v] } else { bounds.0[v] };
        point
    };
    [
        corner(false, false),
        corner(true, false),
        corner(true, true),
        corner(false, true),
    ]
}

/// A freehand stroke while the button is held.
struct Drag {
    points: Vec<SurfacePoint>,
    /// The mirror image so far, for the preview; the final one is made from the
    /// smoothed stroke.
    mirrored: Vec<SurfacePoint>,
    mirror_mesh: Option<u32>,
}

impl Drag {
    fn start(mirror: &Option<paint::Mirror>, ws: &Workspace, hit: SurfacePoint) -> Self {
        let mirror_mesh = match (mirror, &ws.picker) {
            (Some(mirror), Some(picker)) => mirror.target_mesh(picker, &ws.sources, &hit),
            _ => None,
        };
        let mut drag = Self {
            points: Vec::new(),
            mirrored: Vec::new(),
            mirror_mesh,
        };
        drag.extend(mirror, ws, &[hit]);
        drag
    }

    fn extend(&mut self, mirror: &Option<paint::Mirror>, ws: &Workspace, points: &[SurfacePoint]) {
        for point in points {
            self.points.push(*point);
            if let (Some(mirror), Some(picker), Some(target)) =
                (mirror, &ws.picker, self.mirror_mesh)
            {
                self.mirrored
                    .extend(mirror.onto(picker, &ws.sources, target, point));
            }
        }
    }
}

/// Where an export goes.
enum ExportTarget {
    /// The file the user chose in the save dialog.
    File(PathBuf),
    /// Next to the highpoly, named after it; the extension decides the format.
    BesideSource(&'static str),
}

/// File for the lowpoly next to its highpoly: `<stem>_LP.<extension>`, and if that is
/// taken `<stem>_LP01`, `_LP02` … — the first free number. Nothing is ever overwritten.
fn lowpoly_path(source: &Path, extension: &str, taken: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let folder = source.parent()?;
    let stem = source.file_stem()?.to_string_lossy();
    let plain = folder.join(format!("{stem}_LP.{extension}"));
    if !taken(&plain) {
        return Some(plain);
    }
    (1..10_000)
        .map(|n| folder.join(format!("{stem}_LP{n:02}.{extension}")))
        .find(|path| !taken(path))
}

/// A slice line while the button is held: where it started and the preview for the
/// pointer where it was last looked at — the part of the cut seen under the line. The
/// cut around the mesh is only made when the button is released: it walks whole
/// meshes, and doing that for every pointer move makes the viewport stutter.
struct SliceDrag {
    from: [f32; 2],
    to: [f32; 2],
    preview: Vec<Vec<SurfacePoint>>,
}

/// The seams a slice line makes: the cut of its plane with the meshes it passes over
/// and, in mirror mode, the mirror image of every piece.
fn slice_strokes(
    ws: &Workspace,
    mirror: &Option<paint::Mirror>,
    camera: &Camera,
    from: [f32; 2],
    to: [f32; 2],
    spacing: f32,
) -> Vec<Vec<SurfacePoint>> {
    let Some(picker) = &ws.picker else {
        return Vec::new();
    };
    let mut strokes = paint::slice(picker, &ws.sources, camera, from, to, spacing);
    let images: Vec<_> = strokes
        .iter()
        .filter_map(|points| mirror_image(mirror, ws, points, spacing * 0.5))
        .collect();
    strokes.extend(images);
    strokes
}

/// What the tools want drawn on top of the strokes in this frame.
#[derive(Default)]
struct Live {
    cursor: Option<SurfacePoint>,
    /// The Shift line: its points, or `Err` if it cannot be drawn.
    preview: Option<Result<Vec<SurfacePoint>, ()>>,
    /// The stroke end the Shift line snaps to.
    snap: Option<SurfacePoint>,
    mirror_cursor: Option<SurfacePoint>,
    /// The brush rings around the cursor and its mirror image, on the surface.
    rings: Vec<Vec<SurfacePoint>>,
    mirror_preview: Option<Vec<SurfacePoint>>,
    /// Outline of the mirror plane at the mesh under the pointer.
    plane: Option<[V3; 4]>,
    /// The slice line in progress, as two points in front of the scene.
    slice_line: Option<[V3; 2]>,
}

pub struct SmartLodBatcher {
    /// One workspace per source file, so switching tabs loses nothing.
    workspaces: HashMap<String, Workspace>,
    uv_params: UvParams,
    low_params: LowParams,
    /// Source the default target was derived from.
    target_for: Option<Fingerprint>,
    /// An action that waits for the original variant to be shown.
    pending: Option<u32>,
    /// Variant to show once the job that created it is done.
    show_variant: Option<String>,
    export_format: u32,
    /// Write next to the highpoly without asking for a name.
    export_beside: bool,
    export_target: Option<ExportTarget>,
    /// Outcome of the last job, shown at the top of the panel.
    status: String,

    brush: Brush,
    mirror: MirrorSettings,
    tool: Tool,
    /// Tool to switch on as soon as the ray-cast structure exists.
    tool_wanted: Option<Tool>,
    drag: Option<Drag>,
    slice: Option<SliceDrag>,
    erase: Option<EraseAction>,
    /// Why the last Shift-click line or slice was refused.
    line_problem: Option<&'static str>,
    show_islands: bool,
    /// What the overlay in the viewport was built from; rebuilt when it differs.
    overlay_signature: Option<u64>,
    last_ui: Option<Instant>,
}

impl Default for SmartLodBatcher {
    fn default() -> Self {
        Self {
            workspaces: HashMap::new(),
            uv_params: UvParams::default(),
            low_params: LowParams::default(),
            target_for: None,
            pending: None,
            show_variant: None,
            export_format: 0,
            export_beside: true,
            export_target: None,
            status: String::new(),
            brush: Brush::default(),
            mirror: MirrorSettings::default(),
            tool: Tool::None,
            tool_wanted: None,
            drag: None,
            slice: None,
            erase: None,
            line_problem: None,
            show_islands: true,
            overlay_signature: None,
            last_ui: None,
        }
    }
}

fn fingerprint(scene: &Scene) -> Fingerprint {
    let mut fingerprint = Fingerprint {
        path: scene.source_path().to_owned(),
        meshes: scene.mesh_count(),
        ..Fingerprint::default()
    };
    for mesh in scene.meshes() {
        fingerprint.vertices += mesh.positions.len() as u64;
        fingerprint.indices += mesh.indices.len() as u64;
    }
    fingerprint
}

/// 1234567 → "1 234 567".
fn count(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out
}

/// A length in scene units (meters) with a unit that keeps the number readable.
fn length(meters: f32) -> String {
    if !meters.is_finite() {
        "—".to_owned()
    } else if meters == 0.0 {
        // Also catches -0.0, the sum of an empty list.
        "0 mm".to_owned()
    } else if meters.abs() < 0.01 {
        format!("{:.3} mm", meters * 1000.0)
    } else if meters.abs() < 1.0 {
        format!("{:.2} cm", meters * 100.0)
    } else {
        format!("{meters:.3} m")
    }
}

fn seconds(value: f32) -> String {
    if value < 10.0 {
        format!("{value:.2} s")
    } else {
        format!("{value:.1} s")
    }
}

fn line(out: &mut Vec<LineVertex>, a: V3, b: V3, color: [f32; 4]) {
    out.push(LineVertex { position: a, color });
    out.push(LineVertex { position: b, color });
}

/// A point slightly above the surface, so lines do not sink into it.
fn lifted(point: &SurfacePoint, lift: f32) -> V3 {
    math::add(point.position, math::scale(point.normal, lift))
}

fn polyline(out: &mut Vec<LineVertex>, points: &[SurfacePoint], lift: f32, color: [f32; 4]) {
    for pair in points.windows(2) {
        line(out, lifted(&pair[0], lift), lifted(&pair[1], lift), color);
    }
}

/// Point `i` of a stroke, lifted and moved `offset` sideways along the surface.
fn beside(points: &[SurfacePoint], i: usize, offset: f32, lift: f32) -> V3 {
    let before = points[i.saturating_sub(1)].position;
    let after = points[(i + 1).min(points.len() - 1)].position;
    let across = math::normalize(math::cross(points[i].normal, math::sub(after, before)));
    math::add(lifted(&points[i], lift), math::scale(across, offset))
}

/// The two rims of the band a stroke covers: half the width to each side.
fn band(out: &mut Vec<LineVertex>, points: &[SurfacePoint], half_width: f32, lift: f32) {
    for sign in [-1.0, 1.0] {
        for i in 1..points.len() {
            line(
                out,
                beside(points, i - 1, sign * half_width, lift),
                beside(points, i, sign * half_width, lift),
                STROKE_BAND,
            );
        }
    }
}

/// A seam, [`STROKE_PIXELS`] wide: parallel lines `pixel` (world size of a screen
/// pixel) apart. With `pixel` 0 — no camera — it is the single center line.
fn seam(out: &mut Vec<LineVertex>, points: &[SurfacePoint], pixel: f32, lift: f32) {
    if pixel <= 0.0 {
        polyline(out, points, lift, STROKE);
        return;
    }
    let middle = (STROKE_PIXELS - 1) as f32 * 0.5;
    for k in 0..STROKE_PIXELS {
        let offset = (k as f32 - middle) * pixel;
        for i in 1..points.len() {
            line(
                out,
                beside(points, i - 1, offset, lift),
                beside(points, i, offset, lift),
                STROKE,
            );
        }
    }
}

/// The zoom as a whole number of [`ZOOM_STEP`]s, from the world size of a pixel.
fn zoom_step(pixel: f32) -> Option<i32> {
    (pixel.is_finite() && pixel > 0.0).then(|| (pixel.ln() / ZOOM_STEP.ln()).round() as i32)
}

fn ring(out: &mut Vec<LineVertex>, center: &SurfacePoint, radius: f32, lift: f32, color: [f32; 4]) {
    let (tangent, bitangent) = crate::unwrap::plane_basis(center.normal);
    let at = |i: usize| -> V3 {
        let angle = i as f32 / 32.0 * std::f32::consts::TAU;
        let offset = math::add(
            math::scale(tangent, angle.cos() * radius),
            math::scale(bitangent, angle.sin() * radius),
        );
        math::add(lifted(center, lift), offset)
    };
    for i in 0..32 {
        line(out, at(i), at(i + 1), color);
    }
}

impl SmartLodBatcher {
    /// Starts `action`, switching to the original variant first if the source still has
    /// to be read — a job always sees the scene that is shown.
    fn request(&mut self, ui: &Ui, action: u32, has_workspace: bool) {
        if !has_workspace && ui.active_variant() != 0 {
            ui.set_active_variant(0);
            self.pending = Some(action);
        } else {
            ui.start_job(action);
        }
    }

    fn source_section(&self, ui: &Ui, shown: &Fingerprint, workspace: Option<&Workspace>) {
        ui.heading(tr("Source (highpoly)", "Quelle (Highpoly)"));
        let file = Path::new(&shown.path).file_name().map_or_else(
            || tr("(built-in scene)", "(eingebaute Szene)").to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        ui.stat(tr("File", "Datei"), &file);
        // Hidden meshes (hotkey H) are left alone by every step, so single meshes can
        // be worked on separately.
        let scene = ui.scene();
        let visible = (0..scene.mesh_count())
            .filter(|index| scene.mesh_visible(*index))
            .count();
        if visible < scene.mesh_count() as usize {
            ui.stat(
                tr(
                    "Visible (only these are processed)",
                    "Sichtbar (nur diese werden verarbeitet)",
                ),
                &format!("{visible} {} {}", tr("of", "von"), scene.mesh_count()),
            );
        }
        match workspace {
            Some(ws) => {
                ui.stat("Meshes", &ws.sources.len().to_string());
                ui.stat(tr("Triangles", "Dreiecke"), &count(ws.triangles));
                ui.stat(
                    tr("Size (diagonal)", "Größe (Diagonale)"),
                    &length(ws.diagonal),
                );
                ui.stat(
                    tr("UVs in the file", "UVs in der Datei"),
                    if ws.has_uv {
                        tr("yes", "ja")
                    } else {
                        tr("no", "nein")
                    },
                );
            }
            None => {
                ui.stat("Meshes", &shown.meshes.to_string());
                ui.stat(
                    tr("Triangles", "Dreiecke"),
                    &count((shown.indices / 3) as usize),
                );
            }
        }
    }

    /// Panel of the seam tools. Returns the tool the user asked for, if any, and
    /// whether the seam on the mirror plane was asked for.
    fn seam_section(&mut self, ui: &Ui, workspace: Option<&mut Workspace>) -> (Option<Tool>, bool) {
        ui.heading(tr("1 · Paint seams", "1 · Seams malen"));
        let mut wanted = None;
        let mark = |tool: Tool, active: Tool| if tool == active { "⏵ " } else { "" };
        let brush = tr("Seam brush (B)", "Seam-Pinsel (B)");
        if ui.button(&format!("{}{brush}", mark(Tool::Brush, self.tool))) {
            wanted = Some(Tool::Brush);
        }
        let eraser = tr("Eraser (E)", "Radierer (E)");
        if ui.button(&format!("{}{eraser}", mark(Tool::Eraser, self.tool))) {
            wanted = Some(Tool::Eraser);
        }
        if ui.button(&format!("{}Slice (S)", mark(Tool::Slice, self.tool))) {
            wanted = Some(Tool::Slice);
        }
        if self.tool != Tool::None && ui.button(tr("Put tool away (Esc)", "Werkzeug ablegen (Esc)"))
        {
            wanted = Some(Tool::None);
        }
        let diagonal = workspace.as_ref().map_or(0.0, |ws| ws.diagonal);
        ui.slider_f32(
            tr("Width (% of size) · , / .", "Breite (% der Größe) · , / ."),
            &mut self.brush.width,
            WIDTH_MIN,
            WIDTH_MAX,
        );
        ui.slider_f32(
            tr("Thickness (% of size)", "Dicke (% der Größe)"),
            &mut self.brush.thickness,
            0.05,
            10.0,
        );
        if diagonal > 0.0 {
            ui.stat(
                tr("Width / thickness", "Breite / Dicke"),
                &format!(
                    "{} / {}",
                    length(diagonal * self.brush.width / 100.0),
                    length(diagonal * self.brush.thickness / 100.0)
                ),
            );
        }
        ui.slider_f32(
            tr("Smoothing", "Glättung"),
            &mut self.brush.smoothing,
            0.0,
            1.0,
        );
        ui.checkbox(
            tr(
                "Eraser deletes whole strokes",
                "Radierer löscht ganze Striche",
            ),
            &mut self.brush.erase_whole,
        );
        ui.checkbox(
            tr("Mirror (mirror mode)", "Spiegeln (Mirror Mode)"),
            &mut self.mirror.enabled,
        );
        ui.combo(
            tr("Mirror axis", "Spiegelachse"),
            &mut self.mirror.axis,
            &AXES,
        );
        ui.combo(
            tr("Mirror plane through", "Spiegelebene durch"),
            &mut self.mirror.plane,
            &planes(),
        );
        let plane_seam = ui.button(tr(
            "Seam on the mirror plane (selected mesh)",
            "Seam auf der Spiegelebene (selektiertes Mesh)",
        ));

        let Some(ws) = workspace else {
            ui.label(tr(
                "Pick the brush, then paint on the highpoly.",
                "Pinsel wählen, dann auf dem Highpoly malen.",
            ));
            return (wanted, plane_seam);
        };
        if ws.canvas.can_undo() && ui.button(tr("Undo (Ctrl+Z)", "Rückgängig (Ctrl+Z)")) {
            ws.canvas.undo();
        }
        if ws.canvas.can_redo() && ui.button(tr("Redo (Ctrl+Y)", "Wiederholen (Ctrl+Y)")) {
            ws.canvas.redo();
        }
        // As everywhere, hidden meshes are left alone: their seams are neither shown
        // nor counted nor cleared.
        let shown = |stroke: &paint::Stroke| {
            stroke
                .points
                .first()
                .is_some_and(|p| ui.mesh_visible(p.mesh))
        };
        if ws.canvas.strokes().iter().any(|s| shown(s))
            && ui.button(tr("Delete all seams", "Alle Seams löschen"))
        {
            ws.canvas.remove_where(shown);
        }
        let strokes: Vec<_> = ws.canvas.strokes().iter().filter(|s| shown(s)).collect();
        ui.stat(tr("Strokes", "Striche"), &strokes.len().to_string());
        ui.stat(
            tr("Length", "Länge"),
            &length(strokes.iter().map(|s| s.length()).sum::<f32>()),
        );
        match self.tool {
            Tool::Brush => {
                ui.label(tr(
                    "Drag: freehand · Click: anchor · Shift+click: line from the anchor, it \
                     snaps to the end of a seam · , and . change the brush size · \
                     Alt+drag still orbits the camera.",
                    "Ziehen: Freihand · Klick: Anker · Shift+Klick: Linie vom Anker, am \
                     Ende einer Seam rastet sie ein · , und . ändern die Pinselgröße · \
                     Alt+Ziehen dreht weiter die Kamera.",
                ));
                if let Some(problem) = self.line_problem {
                    let prefix = tr("Line not drawn", "Linie nicht gezogen");
                    ui.label(&format!("⚠ {prefix}: {problem}"));
                }
            }
            Tool::Eraser => ui.label(tr(
                "Dragging deletes the pieces it touches.",
                "Ziehen löscht die berührten Teilstücke.",
            )),
            Tool::Slice => {
                ui.label(tr(
                    "Drag a straight line across the mesh with the button held: on release \
                     the seam runs all around the mesh, in the plane of the line and the \
                     view direction. Esc cancels the line · Alt+drag orbits the camera.",
                    "Mit gedrückter Maustaste eine gerade Linie über das Mesh ziehen: Beim \
                     Loslassen entsteht die Seam rund um das Mesh, in der Ebene aus Linie und \
                     Blickrichtung. Esc bricht die Linie ab · Alt+Ziehen dreht die Kamera.",
                ));
                if let Some(problem) = self.line_problem {
                    let prefix = tr("No cut", "Kein Schnitt");
                    ui.label(&format!("⚠ {prefix}: {problem}"));
                }
            }
            Tool::None => {}
        }
        (wanted, plane_seam)
    }

    fn uv_section(&mut self, ui: &Ui, workspace: Option<&Workspace>) -> bool {
        ui.heading(tr("2 · UV generation", "2 · UV-Erzeugung"));
        let params = &mut self.uv_params;
        if workspace.is_some_and(|ws| ws.has_uv) {
            ui.checkbox(
                tr("Keep the file's UVs", "UVs der Datei behalten"),
                &mut params.use_existing,
            );
        } else {
            params.use_existing = false;
        }
        if !params.use_existing {
            ui.checkbox(
                tr(
                    "Add missing cuts automatically",
                    "Fehlende Schnitte automatisch ergänzen",
                ),
                &mut params.auto_complete,
            );
            if params.auto_complete {
                ui.slider_f32(
                    tr("Cone angle auto cut (°)", "Kegelwinkel Auto-Schnitt (°)"),
                    &mut params.cone_angle,
                    30.0,
                    80.0,
                );
            }
            ui.slider_f32(
                tr("Max. distortion", "Max. Verzerrung"),
                &mut params.max_distortion,
                1.1,
                6.0,
            );
            let sizes: Vec<String> = TEXTURE_SIZES.iter().map(|s| format!("{s} px")).collect();
            let sizes: Vec<&str> = sizes.iter().map(String::as_str).collect();
            ui.combo(
                tr("Texture size", "Texturgröße"),
                &mut params.texture,
                &sizes,
            );
            ui.slider_f32("Padding (px)", &mut params.padding_px, 0.0, 32.0);
        }
        let clicked = ui.button(tr("Generate UVs", "UVs erzeugen"));
        ui.checkbox(
            tr(
                "Show island borders in the viewport",
                "Insel-Ränder im Viewport zeigen",
            ),
            &mut self.show_islands,
        );

        let Some(ws) = workspace else {
            return clicked;
        };
        let Some(uv) = &ws.uv else {
            ui.label(tr("No UV map yet.", "Noch keine UV-Map."));
            return clicked;
        };
        if ws.uv_stale(&self.uv_params) {
            ui.label(tr(
                "⚠ UVs out of date (seams or settings changed) — generate again.",
                "⚠ UVs veraltet (Seams oder Einstellungen geändert) — neu erzeugen.",
            ));
        }
        ui.stat(tr("UV islands", "UV-Inseln"), &count(uv.islands));
        if !uv.reports.is_empty() {
            let sum =
                |f: fn(&crate::uvgen::UvReport) -> f32| -> f32 { uv.reports.iter().map(f).sum() };
            let max = |f: fn(&crate::uvgen::UvReport) -> f32| -> f32 {
                uv.reports.iter().map(f).fold(0.0, f32::max)
            };
            let auto: usize = uv.reports.iter().map(|r| r.auto_split).sum();
            ui.stat(
                tr(
                    "Automatically split islands",
                    "Automatisch unterteilte Inseln",
                ),
                &auto.to_string(),
            );
            ui.stat(
                tr("Seams painted", "Seams gemalt"),
                &length(sum(|r| r.user_seam_length)),
            );
            ui.stat(
                tr("Seams automatic", "Seams automatisch"),
                &length(sum(|r| r.auto_seam_length)),
            );
            if uv.open_ends > 0 {
                ui.label(&format!(
                    "⚠ {} {}",
                    uv.open_ends,
                    tr(
                        "seam ends end freely (not connected to a seam or border).",
                        "Seam-Enden enden frei (kein Anschluss an Seam oder Rand).",
                    )
                ));
            }
            if uv.gaps > 0 {
                ui.label(&format!(
                    "⚠ {} {}",
                    uv.gaps,
                    tr(
                        "stroke pieces could not be transferred.",
                        "Strichstücke ließen sich nicht übertragen.",
                    )
                ));
            }
            let n = uv.reports.len() as f32;
            ui.stat(
                tr("Occupancy", "Auslastung"),
                &format!("{:.0} %", sum(|r| r.occupancy) / n * 100.0),
            );
            ui.stat(
                tr(
                    "Angle distortion mean / max",
                    "Winkelverzerrung Mittel / max",
                ),
                &format!(
                    "{:.2} / {:.1}",
                    sum(|r| r.angle_mean) / n,
                    max(|r| r.angle_max)
                ),
            );
            ui.stat(
                tr(
                    "Area distortion mean / max",
                    "Flächenverzerrung Mittel / max",
                ),
                &format!(
                    "{:.2} / {:.1}",
                    sum(|r| r.area_mean) / n,
                    max(|r| r.area_max)
                ),
            );
            ui.stat(
                tr("Texel density", "Texeldichte"),
                &format!("{:.0} px/m", sum(|r| r.texel_density) / n),
            );
            let flipped: usize = uv.reports.iter().map(|r| r.flipped).sum();
            let overlapping: usize = uv.reports.iter().map(|r| r.overlapping).sum();
            ui.stat(
                tr("Flipped / overlapping", "Gespiegelt / überlappend"),
                &format!(
                    "{flipped} {} / {overlapping} {}",
                    tr("triangles", "Dreiecke"),
                    tr("islands", "Inseln")
                ),
            );
        }
        ui.stat(tr("Computing time", "Rechenzeit"), &seconds(uv.seconds));
        clicked
    }

    fn low_section(&mut self, ui: &Ui, workspace: Option<&Workspace>, source_tris: usize) -> bool {
        ui.heading("3 · Lowpoly");
        let params = &mut self.low_params;
        let most = (source_tris.max(8) as i32).max(8);
        ui.input_i32(
            tr("Target triangles", "Ziel-Dreiecke"),
            &mut params.target,
            4,
            most,
        );
        ui.slider_f32(
            tr("Max. error (% of size)", "Max. Fehler (% der Größe)"),
            &mut params.max_error,
            0.01,
            10.0,
        );
        ui.slider_f32("Silhouette", &mut params.silhouette, 0.0, 1.0);
        ui.slider_f32(tr("Normals", "Normalen"), &mut params.normal, 0.0, 1.0);
        ui.slider_f32(
            tr("UV weight", "UV-Gewicht"),
            &mut params.uv_weight,
            0.0,
            4.0,
        );
        ui.combo(
            "Seams",
            &mut params.seam_mode,
            &[
                tr("soft (along the seam)", "weich (entlang der Naht)"),
                tr("hard (fixed)", "hart (fixiert)"),
            ],
        );
        ui.slider_f32(
            tr("Seam weight", "Seam-Gewicht"),
            &mut params.seam_weight,
            0.0,
            1.0,
        );
        ui.slider_f32(
            tr("Island border tolerance (px)", "Inselrand-Toleranz (px)"),
            &mut params.border_tolerance_px,
            0.25,
            16.0,
        );
        ui.slider_f32(
            tr("Border weight", "Rand-Gewicht"),
            &mut params.boundary_weight,
            0.0,
            1.0,
        );
        ui.checkbox(
            tr("Protect material boundaries", "Materialgrenzen schützen"),
            &mut params.protect_materials,
        );
        ui.checkbox(
            tr(
                "Mirror: reduce one half and mirror it",
                "Mirror: eine Hälfte reduzieren und spiegeln",
            ),
            &mut params.mirror,
        );
        if params.mirror {
            ui.combo(
                tr("Mirror axis", "Mirror-Achse"),
                &mut params.mirror_axis,
                &AXES,
            );
            ui.combo(
                tr("Mirror plane through", "Mirror-Ebene durch"),
                &mut params.mirror_plane,
                &planes(),
            );
            ui.combo(
                tr("Mirrored is", "Gespiegelt wird"),
                &mut params.mirror_side,
                &[
                    tr("the positive side (+)", "die positive Seite (+)"),
                    tr("the negative side (−)", "die negative Seite (−)"),
                ],
            );
            ui.slider_f32(
                tr(
                    "Mirror tolerance (% of size)",
                    "Mirror-Toleranz (% der Größe)",
                ),
                &mut params.mirror_tolerance,
                0.1,
                20.0,
            );
            ui.label(tr(
                "Both sides get the same lowpoly; the UV islands of the half are mirrored, \
                 added and packed again.",
                "Beide Seiten bekommen dasselbe Lowpoly; die UV-Inseln der Hälfte werden \
                 gespiegelt dazugelegt und neu gepackt.",
            ));
        }
        let clicked = ui.button(tr("Generate lowpoly", "Lowpoly erzeugen"));

        let Some(low) = workspace.and_then(|ws| ws.low.as_ref()) else {
            ui.label(tr("No lowpoly yet.", "Noch kein Lowpoly."));
            return clicked;
        };
        if workspace.is_some_and(|ws| ws.low_stale(&self.uv_params, &self.low_params)) {
            ui.label(tr(
                "⚠ Lowpoly out of date — generate again.",
                "⚠ Lowpoly veraltet — neu erzeugen.",
            ));
        }
        let note = if low.stopped_early {
            tr(" · target not reached", " · Ziel nicht erreicht")
        } else {
            ""
        };
        ui.stat(
            tr("Triangles", "Dreiecke"),
            &format!("{}{note}", count(low.triangles)),
        );
        ui.stat(
            tr("Largest collapse error", "Größter Collapse-Fehler"),
            &length(low.error),
        );
        ui.stat(tr("Computing time", "Rechenzeit"), &seconds(low.seconds));

        let v = &low.validation;
        ui.separator();
        ui.heading(tr(
            "Check against the highpoly with UVs",
            "Prüfung gegen das Highpoly mit UVs",
        ));
        ui.stat(
            tr("UV islands before / after", "UV-Inseln vorher / nachher"),
            &format!("{} / {}", v.uv_before.islands, v.uv_after.islands),
        );
        let px = self.uv_params.texture_size() as f32;
        ui.stat(
            tr("Island border deviation (UV)", "Inselrand-Abweichung (UV)"),
            &format!("{:.2} px", v.uv_border_deviation * px),
        );
        let lines = |stats: &crate::validate::LineStats| {
            if stats.length_before <= 0.0 {
                tr("none", "keine").to_owned()
            } else {
                format!(
                    "max {} · {} {:.1} %",
                    length(stats.deviation_max),
                    tr("length", "Länge"),
                    stats.length_after / stats.length_before * 100.0
                )
            }
        };
        ui.stat("Seams", &lines(&v.seams));
        ui.stat(tr("Open borders", "Offene Ränder"), &lines(&v.borders));
        ui.stat(
            tr("Material boundaries", "Materialgrenzen"),
            &lines(&v.materials),
        );
        ui.stat(
            tr("Materials before / after", "Materialien vorher / nachher"),
            &format!("{} / {}", v.materials_before, v.materials_after),
        );
        ui.stat(
            tr(
                "Material area, largest change",
                "Materialfläche, größte Änderung",
            ),
            &format!("{:.2} %", v.material_area_change * 100.0),
        );
        ui.stat(
            tr("Surface max / RMS", "Oberfläche max / RMS"),
            &format!(
                "{} / {}",
                length(v.surface_deviation_max),
                length(v.surface_deviation_rms)
            ),
        );
        ui.stat(
            tr("UV flipped / degenerate", "UV gespiegelt / entartet"),
            &format!("{} / {}", v.uv_after.flipped, v.uv_after.degenerate),
        );
        let problems = v.problems();
        if problems.is_empty() {
            ui.label(tr("No problems found.", "Keine Fehler gefunden."));
        } else {
            for problem in problems {
                ui.label(&format!("⚠ {problem}"));
            }
        }
        clicked
    }

    fn export_section(&mut self, ui: &Ui, workspace: Option<&Workspace>) {
        ui.heading(tr("4 · Preview & export", "4 · Vorschau & Export"));
        let variants = ui.variants();
        let active = ui.active_variant() as usize;
        for (index, name) in variants.iter().enumerate() {
            let marker = if index == active { "⏵ " } else { "" };
            let label = match meshinspector_plugin::language() {
                meshinspector_plugin::Language::En => format!("{marker}Show {name}"),
                meshinspector_plugin::Language::De => format!("{marker}{name} anzeigen"),
            };
            if ui.button(&label) {
                ui.set_active_variant(index as u32);
            }
        }
        ui.separator();
        let names: Vec<&str> = FORMATS.iter().map(|f| f.0).collect();
        ui.combo("Format", &mut self.export_format, &names);
        let extension = FORMATS[(self.export_format as usize).min(FORMATS.len() - 1)].1;
        // A built-in scene has no file and therefore no folder to write next to.
        let stem = workspace.and_then(|ws| {
            let source = Path::new(&ws.fingerprint.path);
            source.parent()?;
            Some(source.file_stem()?.to_string_lossy().into_owned())
        });
        let mut beside = false;
        if let Some(stem) = &stem {
            ui.checkbox(
                tr(
                    "Save next to the highpoly (no dialog)",
                    "Neben dem Highpoly speichern (ohne Dialog)",
                ),
                &mut self.export_beside,
            );
            beside = self.export_beside;
            if beside {
                ui.label(&match meshinspector_plugin::language() {
                    meshinspector_plugin::Language::En => format!(
                        "Target: {stem}_LP.{extension} in the highpoly's folder. If the file \
                         exists, it is numbered (_LP01, _LP02 …)."
                    ),
                    meshinspector_plugin::Language::De => format!(
                        "Ziel: {stem}_LP.{extension} im Ordner des Highpoly. Gibt es die Datei \
                         schon, wird nummeriert (_LP01, _LP02 …)."
                    ),
                });
            }
        }
        let ready = workspace.is_some_and(|ws| ws.low.is_some());
        let stale = workspace.is_some_and(|ws| ws.low_stale(&self.uv_params, &self.low_params));
        if !ready {
            ui.label(tr("Export needs a lowpoly.", "Export braucht ein Lowpoly."));
        } else if stale {
            ui.label(tr(
                "⚠ Export blocked: the lowpoly is out of date.",
                "⚠ Export gesperrt: Das Lowpoly ist veraltet.",
            ));
        } else if beside {
            if ui.button(tr("Export lowpoly", "Lowpoly exportieren")) {
                // Which name is free is looked up in the job: no file access here.
                self.export_target = Some(ExportTarget::BesideSource(extension));
                ui.start_job(ACTION_EXPORT);
            }
        } else if ui.button(tr("Export lowpoly…", "Lowpoly exportieren…")) {
            let stem = stem.unwrap_or_else(|| "mesh".to_owned());
            if let Some(path) = ui.save_dialog(&format!("{stem}_LP.{extension}"), extension) {
                self.export_target = Some(ExportTarget::File(PathBuf::from(path)));
                ui.start_job(ACTION_EXPORT);
            }
        }
    }

    /// Ends a freehand drag: a real stroke is smoothed and added, a mere click only
    /// moves the anchor — a click must never leave a tiny cut behind.
    fn finish_drag(
        &mut self,
        ws: &mut Workspace,
        mirror: &Option<paint::Mirror>,
        spacing: f32,
        minimum: f32,
    ) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let length: f32 = drag
            .points
            .windows(2)
            .map(|w| math::distance(w[0].position, w[1].position))
            .sum();
        if drag.points.len() < 2 || length < minimum {
            if let Some(first) = drag.points.first() {
                ws.canvas.set_anchor(*first);
            }
            return;
        }
        let Some(picker) = &ws.picker else {
            return;
        };
        let points = paint::smooth(
            picker,
            &ws.sources,
            &drag.points,
            self.brush.smoothing,
            spacing,
        );
        add_with_mirror(ws, mirror, points, spacing * 0.5);
    }

    /// Handles keys and the pointer for the active tool and returns what the viewport
    /// overlay needs to show for this frame (cursor, preview).
    fn interact(&mut self, ui: &Ui, ws: &mut Workspace, viewport: &Viewport) -> Live {
        let mut live = Live::default();
        let key = |letter: u8, mods: u32| ui.key_pressed(u32::from(letter), mods);
        if key(b'Z', modifiers::CTRL) {
            ws.canvas.undo();
        }
        if key(b'Y', modifiers::CTRL) || key(b'Z', modifiers::CTRL | modifiers::SHIFT) {
            ws.canvas.redo();
        }
        if ui.key_pressed(KEY_ESCAPE, modifiers::NONE) {
            // First Escape drops what is in progress, the next one the tool.
            if self.drag.take().is_none() & self.slice.take().is_none() {
                self.tool = Tool::None;
            }
            self.erase = None;
        }
        if self.tool == Tool::None {
            self.drag = None;
            self.slice = None;
            self.erase = None;
            return live;
        }
        // Only with a tool in hand: otherwise the keys stay free for the viewer.
        // Comma is the left key of the pair and makes the brush smaller, like the left
        // end of the slider.
        if ui.key_pressed(KEY_COMMA, modifiers::NONE) {
            self.brush.width = step_width(self.brush.width, false);
        }
        if ui.key_pressed(KEY_PERIOD, modifiers::NONE) {
            self.brush.width = step_width(self.brush.width, true);
        }
        // Tools work on the highpoly; show it if something else is on screen.
        let variants = ui.variants();
        let shown = variants.get(ui.active_variant() as usize).copied();
        if ui.active_variant() != 0 && shown != Some(UV_VARIANT) {
            ui.set_active_variant(0);
            return live;
        }
        ui.capture_pointer(true);
        if let Some(picker) = &mut ws.picker {
            picker.set_visible(|mesh| ui.mesh_visible(mesh as u32));
        }

        let Some(camera) = Camera::new(viewport.view_proj, viewport.size, viewport.eye) else {
            return live;
        };
        let width = ws.diagonal * self.brush.width / 100.0;
        let thickness = ws.diagonal * self.brush.thickness / 100.0;
        let hit = match (&ws.picker, viewport.over) {
            (Some(picker), true) => {
                let (origin, direction) = camera.ray(viewport.pointer);
                picker.raycast(&ws.sources, origin, direction)
            }
            _ => None,
        };
        // Distance of the points of a line in space. Not tied to the zoom: a line drawn
        // from far away has to follow the surface as closely as one drawn close up.
        let line_spacing = width * 0.25;
        let spacing = hit.map_or(line_spacing, |h| {
            line_spacing.max(camera.world_per_pixel(h.position) * 3.0)
        });
        live.cursor = hit;
        let mirror = self.mirror.enabled.then(|| self.mirror.plane(ws));
        if let (Some(mirror), Some(picker), Some(hit)) = (&mirror, &ws.picker, &hit) {
            // On the plane itself the image is the cursor; one ring is enough there.
            live.mirror_cursor = mirror
                .point(picker, &ws.sources, hit)
                .filter(|image| math::distance(image.position, hit.position) > line_spacing);
            let bounds = if mirror.across_meshes {
                ws.scene_bounds()
            } else {
                ws.bounds[hit.mesh as usize]
            };
            live.plane = Some(plane_outline(mirror, hit.mesh, bounds));
        }

        if let (Some(picker), true) = (&ws.picker, self.tool != Tool::Slice) {
            for center in live.cursor.iter().chain(&live.mirror_cursor) {
                live.rings.push(paint::surface_ring(
                    picker,
                    &ws.sources,
                    center,
                    width * 0.5,
                ));
            }
        }

        match self.tool {
            Tool::Brush => {
                // Preview of the Shift line, recomputed while the pointer moves.
                let preview = match (viewport.shift, ws.canvas.anchor(), &ws.picker, hit) {
                    (true, Some(anchor), Some(picker), Some(hit)) if self.drag.is_none() => {
                        // Near the end of a seam the line ends exactly on it, so the
                        // two are one connected seam (a closed loop, for example).
                        let snapped = paint::snap_to_end(
                            ws.canvas.strokes(),
                            &hit,
                            width * 0.5,
                            Some(anchor.position),
                        )
                        .and_then(|end| {
                            let points = paint::line_to_end(
                                picker,
                                &ws.sources,
                                &camera,
                                anchor,
                                &end,
                                line_spacing,
                                thickness,
                            )?;
                            Some((points, end))
                        });
                        Some(match snapped {
                            Some((points, end)) => {
                                live.snap = Some(end);
                                Ok(points)
                            }
                            None => paint::surface_line(
                                picker,
                                &ws.sources,
                                &camera,
                                anchor,
                                viewport.pointer,
                                line_spacing,
                                thickness,
                            ),
                        })
                    }
                    _ => None,
                };
                if viewport.pressed && !viewport.alt && hit.is_some() {
                    self.line_problem = None;
                    match preview {
                        Some(Ok(points)) => {
                            add_with_mirror(ws, &mirror, points, line_spacing * 0.5);
                        }
                        Some(Err(problem)) => {
                            self.line_problem = Some(match problem {
                                paint::LineError::AnchorHidden => tr(
                                    "The anchor is hidden from this view",
                                    "Der Anker ist aus dieser Ansicht verdeckt",
                                ),
                                paint::LineError::LeavesSurface => {
                                    tr("The line leaves the mesh", "Die Linie verlässt das Mesh")
                                }
                                paint::LineError::Jump => tr(
                                    "It would jump to another part or across a gap",
                                    "Sie würde auf ein anderes Teil oder über eine Lücke springen",
                                ),
                            });
                        }
                        None => {
                            self.drag = hit.map(|hit| Drag::start(&mirror, ws, hit));
                        }
                    }
                } else if let Some(preview) = preview {
                    if let Ok(points) = &preview {
                        live.mirror_preview = mirror_image(&mirror, ws, points, line_spacing * 0.5);
                    }
                    live.preview = Some(preview.map_err(|_| ()));
                }

                if viewport.down {
                    // The way from the last point to the pointer is traced on the
                    // surface like a Shift line: a fast stroke gets the points in
                    // between, and a stroke never bridges a gap or an occluder.
                    let step = match (&self.drag, hit, &ws.picker) {
                        (Some(drag), Some(hit), Some(picker)) => {
                            let last = drag.points[drag.points.len() - 1];
                            if math::distance(last.position, hit.position) < spacing {
                                None
                            } else {
                                Some(
                                    paint::trace(
                                        picker,
                                        &ws.sources,
                                        &camera,
                                        &last,
                                        viewport.pointer,
                                        spacing,
                                        thickness,
                                    )
                                    .map_err(|_| hit),
                                )
                            }
                        }
                        _ => None,
                    };
                    match step {
                        Some(Ok(points)) => {
                            if let Some(drag) = &mut self.drag {
                                drag.extend(&mirror, ws, &points);
                            }
                        }
                        Some(Err(hit)) => {
                            // No silent bridge: the stroke ends here, a new one begins.
                            self.finish_drag(ws, &mirror, spacing, width * 0.5);
                            self.drag = Some(Drag::start(&mirror, ws, hit));
                        }
                        None => {}
                    }
                } else if self.drag.is_some() {
                    self.finish_drag(ws, &mirror, spacing, width * 0.5);
                }
            }
            Tool::Eraser => {
                if viewport.pressed && !viewport.alt && viewport.over {
                    self.erase = Some(ws.canvas.begin_erase());
                }
                if !viewport.down {
                    self.erase = None;
                }
                if let (Some(action), Some(hit)) = (&mut self.erase, hit) {
                    let whole = self.brush.erase_whole;
                    ws.canvas.erase(action, &hit, width * 0.5, whole);
                    if let Some(image) = live.mirror_cursor {
                        ws.canvas.erase(action, &image, width * 0.5, whole);
                    }
                }
            }
            Tool::Slice => {
                if viewport.pressed && !viewport.alt && viewport.over {
                    self.line_problem = None;
                    self.slice = Some(SliceDrag {
                        from: viewport.pointer,
                        to: viewport.pointer,
                        preview: Vec::new(),
                    });
                }
                if let Some(mut slice) = self.slice.take() {
                    if viewport.down && slice.to != viewport.pointer {
                        slice.to = viewport.pointer;
                        slice.preview = ws.picker.as_ref().map_or_else(Vec::new, |picker| {
                            paint::slice_preview(picker, &ws.sources, &camera, slice.from, slice.to)
                        });
                    }
                    if viewport.down {
                        // Drawn a little in front of the near plane, so the line is
                        // never hidden by the mesh it crosses.
                        let in_front = |pixel: [f32; 2]| {
                            let (origin, direction) = camera.ray(pixel);
                            let near = math::distance(camera.eye, origin);
                            math::add(origin, math::scale(direction, near * 0.5))
                        };
                        live.slice_line = Some([in_front(slice.from), in_front(slice.to)]);
                        self.slice = Some(slice);
                    } else {
                        // Released: now, once, the cut all the way around.
                        let to = viewport.pointer;
                        let cuts =
                            slice_strokes(ws, &mirror, &camera, slice.from, to, line_spacing);
                        let across = math::distance(
                            [slice.from[0], slice.from[1], 0.0],
                            [to[0], to[1], 0.0],
                        );
                        if !ws.canvas.add_strokes(cuts, None) && across >= paint::SLICE_MIN_PIXELS {
                            self.line_problem = Some(tr(
                                "The line is not over any visible mesh",
                                "Die Linie liegt über keinem sichtbaren Mesh",
                            ));
                        }
                    }
                }
            }
            Tool::None => {}
        }
        live
    }

    /// Sends the overlay to the host if anything it shows has changed.
    fn update_overlay(&mut self, ui: &Ui, ws: Option<&Workspace>, live: &Live) {
        use std::hash::{Hash, Hasher};
        let variants = ui.variants();
        let shown = variants.get(ui.active_variant() as usize).copied();
        // Strokes and island borders belong to the highpoly; on the lowpoly they would
        // float beside the surface.
        let on_source = ui.active_variant() == 0 || shown == Some(UV_VARIANT);
        // After the panel was closed the host dropped the overlay; send it again.
        let resumed = self.last_ui.is_none_or(|at| at.elapsed().as_millis() > 300);
        self.last_ui = Some(Instant::now());

        // World size of a screen pixel at the middle of the scene, in zoom steps.
        let zoom = ws.and_then(|ws| {
            let viewport = ui.viewport()?;
            let camera = Camera::new(viewport.view_proj, viewport.size, viewport.eye)?;
            let (min, max) = ws.scene_bounds();
            zoom_step(camera.world_per_pixel(math::lerp(min, max, 0.5)))
        });
        let pixel = zoom.map_or(0.0, |step| ZOOM_STEP.powi(step));

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let bits = |p: V3| p.map(f32::to_bits);
        if let (Some(ws), true) = (ws, on_source) {
            zoom.hash(&mut hasher);
            ws.fingerprint.path.hash(&mut hasher);
            ws.canvas.revision().hash(&mut hasher);
            ws.canvas
                .anchor()
                .map(|a| bits(a.position))
                .hash(&mut hasher);
            self.tool.hash(&mut hasher);
            self.brush.width.to_bits().hash(&mut hasher);
            self.mirror.hash(&mut hasher);
            live.cursor.map(|c| bits(c.position)).hash(&mut hasher);
            live.mirror_cursor
                .map(|c| bits(c.position))
                .hash(&mut hasher);
            live.snap.map(|c| bits(c.position)).hash(&mut hasher);
            live.plane
                .map(|corners| corners.map(bits))
                .hash(&mut hasher);
            self.drag
                .as_ref()
                .map(|d| (d.points.len(), d.mirrored.len()))
                .hash(&mut hasher);
            live.slice_line.map(|ends| ends.map(bits)).hash(&mut hasher);
            self.slice
                .as_ref()
                .map(|s| s.preview.iter().map(Vec::len).collect::<Vec<_>>())
                .hash(&mut hasher);
            match &live.preview {
                Some(Ok(points)) => points.len().hash(&mut hasher),
                Some(Err(())) => 1u8.hash(&mut hasher),
                None => 0u8.hash(&mut hasher),
            }
            live.mirror_preview.as_ref().map(Vec::len).hash(&mut hasher);
            for index in 0..ws.sources.len() {
                let visible = ui.mesh_visible(index as u32);
                let islands = self.show_islands && ws.uv_mesh_current(index, &self.uv_params);
                (visible, islands).hash(&mut hasher);
            }
            ws.uv.as_ref().map(|uv| uv.serial).hash(&mut hasher);
        }
        let signature = hasher.finish();
        if !resumed && self.overlay_signature == Some(signature) {
            return;
        }
        self.overlay_signature = Some(signature);

        let mut out = Vec::new();
        if let (Some(ws), true) = (ws, on_source) {
            let lift = ws.diagonal * 0.001;
            let half_width = ws.diagonal * self.brush.width / 200.0;
            // Hidden meshes show nothing: their seams would hang in the air, out of
            // reach of the eraser.
            let visible = |mesh: usize| ui.mesh_visible(mesh as u32);
            if let (Some(uv), true) = (&ws.uv, self.show_islands) {
                for (index, lines) in uv.border_lines.iter().enumerate() {
                    // Borders of outdated UVs are left out: an erased seam would
                    // otherwise seem to stay, in another color.
                    if visible(index) && ws.uv_mesh_current(index, &self.uv_params) {
                        for segment in lines {
                            line(&mut out, segment[0], segment[1], ISLAND);
                        }
                    }
                }
            }
            for stroke in ws.canvas.strokes() {
                if !stroke
                    .points
                    .first()
                    .is_some_and(|p| visible(p.mesh as usize))
                {
                    continue;
                }
                seam(&mut out, &stroke.points, pixel, lift);
                if self.tool != Tool::None {
                    band(&mut out, &stroke.points, half_width, lift);
                }
            }
            if let Some(drag) = &self.drag {
                polyline(&mut out, &drag.points, lift, LIVE);
                polyline(&mut out, &drag.mirrored, lift, LIVE);
            }
            if let Some(slice) = &self.slice {
                for cut in &slice.preview {
                    polyline(&mut out, cut, lift, BRUSH);
                }
            }
            if let Some([from, to]) = live.slice_line {
                line(&mut out, from, to, LIVE);
            }
            if self.tool != Tool::None {
                if let Some(corners) = &live.plane {
                    for i in 0..4 {
                        line(&mut out, corners[i], corners[(i + 1) % 4], PLANE);
                    }
                }
                if let Some(anchor) = ws.canvas.anchor() {
                    ring(&mut out, anchor, half_width * 0.4, lift, LIVE);
                }
                if let Some(points) = &live.mirror_preview {
                    polyline(&mut out, points, lift, BRUSH);
                }
                if let Some(end) = &live.snap {
                    // Two small rings around the end the line will close on.
                    ring(&mut out, end, half_width * 0.3, lift, BRUSH);
                    ring(&mut out, end, half_width * 0.5, lift, BRUSH);
                }
                match &live.preview {
                    Some(Ok(points)) => polyline(&mut out, points, lift, BRUSH),
                    Some(Err(())) => {
                        if let (Some(anchor), Some(cursor)) = (ws.canvas.anchor(), &live.cursor) {
                            line(
                                &mut out,
                                lifted(anchor, lift),
                                lifted(cursor, lift),
                                INVALID,
                            );
                        }
                    }
                    None => {}
                }
                let color = if self.tool == Tool::Eraser {
                    INVALID
                } else {
                    BRUSH
                };
                for ring in &live.rings {
                    polyline(&mut out, ring, lift, color);
                }
            }
        }
        ui.overlay_lines(&out);
    }

    fn load(&mut self, job: &Job) -> bool {
        let scene = job.scene();
        let key = scene.source_path().to_owned();
        if self.workspaces.contains_key(&key) {
            return true;
        }
        job.progress(0.0, tr("Reading the source", "Quelle einlesen"));
        let mut sources = Vec::new();
        for view in scene.meshes() {
            if job.cancelled() {
                return false;
            }
            let sections: Vec<SectionRange> = view
                .sections
                .iter()
                .map(|s| SectionRange {
                    material: s.material,
                    first_index: s.first_index,
                    index_count: s.index_count,
                })
                .collect();
            sources.push(WorkMesh::from_arrays(
                view.name,
                view.positions,
                view.normals,
                view.uvs,
                view.indices,
                &sections,
            ));
        }
        if sources.is_empty() {
            job.notice(tr("No mesh loaded", "Kein Mesh geladen"));
            return false;
        }
        // Development aid: with SLB_DUMP_DIR set, the source meshes are written out so
        // a problem seen in the application can be replayed as a test (`realdata.rs`).
        if let Ok(dir) = std::env::var("SLB_DUMP_DIR") {
            for (index, mesh) in sources.iter().enumerate() {
                let path = Path::new(&dir).join(format!("{index}_{}.slbmesh", mesh.name));
                if let Err(error) = std::fs::write(&path, crate::realdata::encode(mesh)) {
                    job.notice(&format!("Dump {}: {error}", path.display()));
                }
            }
        }
        let materials = (0..scene.material_count())
            .map(|i| scene.material_name(i).to_owned())
            .collect();
        self.workspaces
            .insert(key, Workspace::new(fingerprint(&scene), sources, materials));
        true
    }

    fn prepare(&mut self, job: &Job) {
        if !self.load(job) {
            self.tool_wanted = None;
            return;
        }
        let key = job.scene().source_path().to_owned();
        let Some(ws) = self.workspaces.get_mut(&key) else {
            return;
        };
        if ws.picker.is_some() {
            return;
        }
        let started = Instant::now();
        let mut progress = |fraction: f32| {
            job.progress(fraction, tr("Preparing to paint", "Malen vorbereiten"));
            !job.cancelled()
        };
        match Picker::build(&ws.sources, &mut progress) {
            Some(picker) => {
                ws.picker = Some(picker);
                self.status = format!(
                    "{} {}.",
                    tr("Painting prepared in", "Malen vorbereitet in"),
                    seconds(started.elapsed().as_secs_f32())
                );
            }
            None => {
                self.tool_wanted = None;
                self.status = tr("Preparation cancelled.", "Vorbereitung abgebrochen.").into();
            }
        }
    }

    /// Adds the cut of the selected meshes with the mirror plane as seams — the seam
    /// one would otherwise paint along the middle of a symmetric model. One action.
    fn plane_seam(&mut self, job: &Job) {
        if !self.load(job) {
            return;
        }
        let scene = job.scene();
        let key = scene.source_path().to_owned();
        let selected = selected_meshes(&scene);
        let Some(ws) = self.workspaces.get_mut(&key) else {
            return;
        };
        if selected.is_empty() {
            self.status = tr(
                "No mesh selected — the seam on the mirror plane is made only for selected \
                 meshes.",
                "Kein Mesh selektiert — die Seam auf der Spiegelebene entsteht nur für \
                 selektierte Meshes.",
            )
            .into();
            job.notice(&self.status);
            return;
        }
        let mirror = self.mirror.plane(ws);
        let spacing = ws.diagonal * self.brush.width / 400.0;
        let mut strokes = Vec::new();
        for (done, &mesh) in selected.iter().enumerate() {
            if job.cancelled() {
                self.status = tr(
                    "Cancelled; nothing was changed.",
                    "Abgebrochen; es wurde nichts geändert.",
                )
                .into();
                return;
            }
            job.progress(
                done as f32 / selected.len() as f32,
                tr("Cut with the mirror plane", "Schnitt mit der Spiegelebene"),
            );
            if let Some(source) = ws.sources.get(mesh as usize) {
                strokes.extend(paint::plane_section(
                    source,
                    mesh,
                    &paint::Plane::axis(mirror.axis, mirror.offset(mesh)),
                    spacing,
                ));
            }
        }
        let pieces = strokes.len();
        let total: f32 = strokes
            .iter()
            .flat_map(|s| s.windows(2))
            .map(|w| math::distance(w[0].position, w[1].position))
            .sum();
        self.status = if ws.canvas.add_strokes(strokes, None) {
            match meshinspector_plugin::language() {
                meshinspector_plugin::Language::En => format!(
                    "Seam on the {} plane: {pieces} lines, {}.",
                    AXES[mirror.axis],
                    length(total)
                ),
                meshinspector_plugin::Language::De => format!(
                    "Seam auf der {}-Ebene: {pieces} Linien, {}.",
                    AXES[mirror.axis],
                    length(total)
                ),
            }
        } else {
            tr(
                "The mirror plane does not cut the selected mesh.",
                "Die Spiegelebene schneidet das selektierte Mesh nicht.",
            )
            .into()
        };
    }

    /// Publishes `meshes` (one slot per mesh of the scene, same order) as a variant.
    /// A mesh without a result keeps the geometry of the scene the job started from.
    fn commit(job: &Job, name: &str, meshes: &[Option<&WorkMesh>]) -> bool {
        for (index, mesh) in meshes.iter().enumerate() {
            let Some(mesh) = mesh else {
                continue;
            };
            let host = mesh.to_host();
            let sections: Vec<Section> = host
                .sections
                .iter()
                .map(|s| Section {
                    material: s.material,
                    first_index: s.first_index,
                    index_count: s.index_count,
                })
                .collect();
            let data = MeshData {
                name: &mesh.name,
                positions: &host.positions,
                normals: Some(&host.normals),
                uvs: Some(&host.uvs),
                indices: &host.indices,
                sections: Some(&sections),
                polygons: 0,
                edge_flags: None,
            };
            if !job.replace_mesh(index as u32, &data) {
                return false;
            }
        }
        job.commit(name)
    }

    fn pipeline(&mut self, action: u32, job: &Job) {
        let started = Instant::now();
        if !self.load(job) {
            return;
        }
        let key = job.scene().source_path().to_owned();
        let uv_params = self.uv_params.clone();
        let low_params = self.low_params.clone();
        let Some(ws) = self.workspaces.get_mut(&key) else {
            return;
        };
        // Only what the viewport shows is processed (state at the start of the job).
        let scene = job.scene();
        let visible: Vec<bool> = (0..ws.sources.len() as u32)
            .map(|index| scene.mesh_visible(index))
            .collect();
        let is_visible = |index: usize| visible.get(index).copied().unwrap_or(true);
        // tr("Generate lowpoly", "Lowpoly erzeugen") makes the UVs first where a visible mesh has none yet.
        let missing_uv = ws.uv.as_ref().is_none_or(|uv| {
            (0..ws.sources.len()).any(|index| is_visible(index) && uv.meshes[index].is_none())
        });
        let want_uv = action != ACTION_LOW || missing_uv || ws.uv_stale(&uv_params);
        let want_low = action != ACTION_UV;
        // Share of the progress bar the first stage gets when both run.
        let split = if want_uv && want_low { 0.6 } else { 1.0 };

        if want_uv {
            let snap = ws.diagonal * self.brush.width / 100.0;
            let mut progress = |fraction: f32, label: &str| {
                job.progress(fraction * split, label);
                !job.cancelled()
            };
            match ws.build_uv(&uv_params, snap, &is_visible, &mut progress) {
                Ok(()) => {}
                Err(StageError::Cancelled) => {
                    self.status = tr(
                        "UV generation cancelled; the previous state remains.",
                        "UV-Erzeugung abgebrochen; der vorherige Stand bleibt.",
                    )
                    .into();
                    return;
                }
                Err(StageError::Message(text)) => {
                    job.notice(&text);
                    let prefix = tr("UV generation not possible", "UV-Erzeugung nicht möglich");
                    self.status = format!("{prefix} — {text}");
                    return;
                }
            }
            if let Some(uv) = &ws.uv {
                // The host rebuilds tangents for the full-resolution mesh; on millions
                // of triangles that takes a moment and should not look like a stall.
                job.progress(
                    split,
                    tr(
                        "Handing the UV variant to the viewport",
                        "UV-Variante an den Viewport übergeben",
                    ),
                );
                let meshes: Vec<Option<&WorkMesh>> = uv.meshes.iter().map(Option::as_ref).collect();
                if !Self::commit(job, UV_VARIANT, &meshes) {
                    return;
                }
                self.show_variant = Some(UV_VARIANT.to_owned());
            }
        }
        if want_low {
            let base = if want_uv { split } else { 0.0 };
            let mut progress = |fraction: f32, label: &str| {
                job.progress(base + fraction * (1.0 - base), label);
                !job.cancelled()
            };
            match ws.build_low(&low_params, &is_visible, &mut progress) {
                Ok(()) => {}
                Err(StageError::Cancelled) => {
                    self.status = tr(
                        "Reduction cancelled; the previous state remains.",
                        "Reduktion abgebrochen; der vorherige Stand bleibt.",
                    )
                    .into();
                    return;
                }
                Err(StageError::Message(text)) => {
                    job.notice(&text);
                    self.status = text;
                    return;
                }
            }
            if let Some(low) = &ws.low {
                job.progress(
                    1.0,
                    tr(
                        "Handing the lowpoly to the viewport",
                        "Lowpoly an den Viewport übergeben",
                    ),
                );
                let meshes: Vec<Option<&WorkMesh>> = low
                    .parts
                    .iter()
                    .map(|part| part.as_ref().map(|part| &part.mesh))
                    .collect();
                if !Self::commit(job, LOW_VARIANT, &meshes) {
                    return;
                }
                for problem in low.validation.problems() {
                    job.notice(&format!("Lowpoly: {problem}"));
                }
                self.show_variant = Some(LOW_VARIANT.to_owned());
            }
        }
        self.status = format!(
            "{} {}.",
            tr("Done in", "Fertig in"),
            seconds(started.elapsed().as_secs_f32())
        );
        // The result is on screen now; an active tool would switch back to the highpoly.
        self.tool = Tool::None;
        log_summary(job, ws);
    }

    fn export(&mut self, job: &Job) {
        let Some(target) = self.export_target.take() else {
            return;
        };
        let key = job.scene().source_path().to_owned();
        let Some(ws) = self.workspaces.get(&key) else {
            job.notice(tr(
                "No work state for this file",
                "Kein Arbeitsstand für diese Datei",
            ));
            return;
        };
        let Some(low) = &ws.low else {
            job.notice(tr("Export needs a lowpoly", "Export braucht ein Lowpoly"));
            return;
        };
        // The panel blocks this already; a second check costs nothing and guarantees
        // that a stale result never reaches a file.
        if ws.low_stale(&self.uv_params, &self.low_params) {
            job.notice(tr(
                "Export refused: the lowpoly is out of date",
                "Export abgelehnt: Das Lowpoly ist veraltet",
            ));
            return;
        }
        let path = match target {
            ExportTarget::File(path) => path,
            ExportTarget::BesideSource(extension) => {
                let source = Path::new(&ws.fingerprint.path);
                match lowpoly_path(source, extension, &|path| path.exists()) {
                    Some(path) => path,
                    None => {
                        job.notice(tr(
                            "No free file name next to the highpoly",
                            "Kein freier Dateiname neben dem Highpoly",
                        ));
                        self.status = tr("Export failed.", "Export fehlgeschlagen.").into();
                        return;
                    }
                }
            }
        };
        let obj = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("obj"));
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        job.progress(0.1, tr("Writing the lowpoly", "Lowpoly schreiben"));
        // As everywhere: hidden meshes are left out.
        let scene = job.scene();
        let meshes: Vec<&WorkMesh> = low
            .parts
            .iter()
            .enumerate()
            .filter(|(index, _)| scene.mesh_visible(*index as u32))
            .filter_map(|(_, part)| part.as_ref().map(|part| &part.mesh))
            .collect();
        if meshes.is_empty() {
            job.notice(tr(
                "Export: no visible mesh has a lowpoly",
                "Export: Kein sichtbares Mesh hat ein Lowpoly",
            ));
            self.status = tr("Nothing exported.", "Nichts exportiert.").into();
            return;
        }
        let text = if obj {
            export::obj(&meshes, &ws.material_names)
        } else {
            export::fbx(&meshes, &ws.material_names)
        };
        if job.cancelled() {
            self.status = tr("Export cancelled.", "Export abgebrochen.").into();
            return;
        }
        job.progress(0.7, tr("Writing the file", "Datei schreiben"));
        if let Err(error) = std::fs::write(&path, text) {
            let not_written = tr("not written", "nicht geschrieben");
            job.notice(&format!("{} {not_written}: {error}", path.display()));
            self.status = tr("Export failed.", "Export fehlgeschlagen.").into();
            return;
        }
        let report = path.with_file_name(format!("{stem}_report.json"));
        if let Err(error) = std::fs::write(&report, report_json(ws)) {
            let not_written = tr("Report not written", "Report nicht geschrieben");
            job.notice(&format!("{not_written}: {error}"));
        }
        self.status = format!(
            "{} {} (+ {stem}_report.json) {} {}",
            tr("Exported:", "Exportiert:"),
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            tr("to", "nach"),
            path.parent()
                .map(|folder| folder.display().to_string())
                .unwrap_or_default()
        );
        job.notice(&self.status);
    }
}

/// The tool a hotkey asks for; `pressed` reports (and uses up) a letter key.
fn hotkey_tool(pressed: impl Fn(u8) -> bool) -> Option<Tool> {
    if pressed(b'B') {
        Some(Tool::Brush)
    } else if pressed(b'E') {
        Some(Tool::Eraser)
    } else if pressed(b'S') {
        Some(Tool::Slice)
    } else {
        None
    }
}

/// A painting tool needs the ray-cast structure. Whoever asks for the tool — button or
/// hotkey — gets it built first if it is missing; a run of the pipeline does not build
/// it, so after "Seam auf der Spiegelebene" and tr("Generate UVs", "UVs erzeugen") it may still be missing.
fn needs_prepare(tool: Tool, picker_ready: bool) -> bool {
    tool != Tool::None && !picker_ready
}

/// Adds a finished stroke and, in mirror mode, its mirror image as one undoable
/// action. The anchor stays on the side that was painted.
fn add_with_mirror(
    ws: &mut Workspace,
    mirror: &Option<paint::Mirror>,
    points: Vec<SurfacePoint>,
    merge: f32,
) {
    let image = mirror_image(mirror, ws, &points, merge);
    let anchor = points.last().copied();
    let mut strokes = vec![points];
    strokes.extend(image);
    ws.canvas.add_strokes(strokes, anchor);
}

/// One line per run in the log (and the viewport), for measurements.
fn log_summary(job: &Job, ws: &Workspace) {
    let mut text = format!("{} Tris", count(ws.triangles));
    if let Some(uv) = &ws.uv {
        text += &format!(
            " · UV {} {} {}",
            uv.islands,
            tr("islands in", "Inseln in"),
            seconds(uv.seconds)
        );
    }
    if let Some(low) = &ws.low {
        text += &format!(
            " · Lowpoly {} {} {}",
            count(low.triangles),
            tr("in", "in"),
            seconds(low.seconds)
        );
    }
    job.notice(&text);
    if let Some(low) = &ws.low {
        let v = &low.validation;
        let template = match meshinspector_plugin::language() {
            meshinspector_plugin::Language::En => [
                "Check: islands",
                "seams max",
                "borders max",
                "material boundaries max",
                "surface max",
                "UV flipped",
                "problems",
            ],
            meshinspector_plugin::Language::De => [
                "Prüfung: Inseln",
                "Seams max",
                "Ränder max",
                "Materialgrenzen max",
                "Oberfläche max",
                "UV gespiegelt",
                "Fehler",
            ],
        };
        job.notice(&format!(
            "{} {}/{} · {} {} · {} {} · {} {} ·              {} {} / RMS {} · {} {} · {} {}",
            template[0],
            v.uv_before.islands,
            v.uv_after.islands,
            template[1],
            length(v.seams.deviation_max),
            template[2],
            length(v.borders.deviation_max),
            template[3],
            length(v.materials.deviation_max),
            template[4],
            length(v.surface_deviation_max),
            length(v.surface_deviation_rms),
            template[5],
            v.uv_after.flipped,
            template[6],
            v.problems().len()
        ));
    }
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The measurements of the last run as JSON, written next to an export.
pub fn report_json(ws: &Workspace) -> String {
    let number = |v: f32| {
        if v.is_finite() {
            format!("{v}")
        } else {
            "null".to_owned()
        }
    };
    let mut out = String::from("{\n");
    out += &format!("  \"source\": {},\n", json_string(&ws.fingerprint.path));
    out += &format!("  \"meshes\": {},\n", ws.sources.len());
    out += &format!("  \"source_triangles\": {},\n", ws.triangles);
    out += &format!("  \"painted_strokes\": {},\n", ws.canvas.strokes().len());
    if let Some(uv) = &ws.uv {
        out += "  \"uv\": {\n";
        out += &format!("    \"islands\": {},\n", uv.islands);
        out += &format!("    \"generated\": {},\n", !uv.params.use_existing);
        out += &format!(
            "    \"automatically_split_islands\": {},\n",
            uv.reports.iter().map(|r| r.auto_split).sum::<usize>()
        );
        out += &format!("    \"open_seam_ends\": {},\n", uv.open_ends);
        out += &format!("    \"texture_size\": {},\n", uv.params.texture_size());
        out += &format!("    \"padding_px\": {},\n", number(uv.params.padding_px));
        out += &format!("    \"seconds\": {}\n  }},\n", number(uv.seconds));
    }
    match &ws.low {
        Some(low) => {
            let v = &low.validation;
            out += "  \"lowpoly\": {\n";
            out += &format!("    \"triangles\": {},\n", low.triangles);
            out += &format!("    \"target_reached\": {},\n", !low.stopped_early);
            out += &format!("    \"uv_islands_before\": {},\n", v.uv_before.islands);
            out += &format!("    \"uv_islands_after\": {},\n", v.uv_after.islands);
            out += &format!("    \"uv_flipped\": {},\n", v.uv_after.flipped);
            let fields = [
                ("collapse_error", low.error),
                ("uv_border_deviation", v.uv_border_deviation),
                ("seam_deviation_max", v.seams.deviation_max),
                ("border_deviation_max", v.borders.deviation_max),
                ("material_boundary_deviation_max", v.materials.deviation_max),
                ("material_area_change", v.material_area_change),
                ("surface_deviation_max", v.surface_deviation_max),
                ("surface_deviation_rms", v.surface_deviation_rms),
                ("seconds", low.seconds),
            ];
            for (name, value) in fields {
                out += &format!("    \"{name}\": {},\n", number(value));
            }
            let problems: Vec<String> = v.problems().iter().map(|p| json_string(p)).collect();
            out += &format!("    \"problems\": [{}]\n  }}\n", problems.join(", "));
        }
        None => out += "  \"lowpoly\": null\n",
    }
    out += "}\n";
    out
}

impl Plugin for SmartLodBatcher {
    fn ui(&mut self, ui: &Ui) {
        let scene = ui.scene();
        if scene.revision() == 0 {
            ui.label(tr("No mesh loaded.", "Kein Mesh geladen."));
            return;
        }
        let shown = fingerprint(&scene);
        let key = shown.path.clone();
        // A file that changed on disk and was reloaded no longer matches the workspace.
        if ui.active_variant() == 0
            && self
                .workspaces
                .get(&key)
                .is_some_and(|ws| ws.fingerprint != shown)
        {
            self.workspaces.remove(&key);
            self.tool = Tool::None;
            ui.notice(tr(
                "The source has changed — the work state was discarded",
                "Quelle hat sich geändert — der Arbeitsstand wurde verworfen",
            ));
        }
        let has_workspace = self.workspaces.contains_key(&key);

        if let Some(action) = self.pending {
            if ui.active_variant() == 0 {
                self.pending = None;
                ui.start_job(action);
            }
            return;
        }
        if let Some(name) = self.show_variant.take() {
            if let Some(index) = ui.variants().iter().position(|v| *v == name) {
                ui.set_active_variant(index as u32);
            }
        }

        let source_tris = self
            .workspaces
            .get(&key)
            .map_or((shown.indices / 3) as usize, |ws| ws.triangles);
        if ui.active_variant() == 0 && self.target_for.as_ref() != Some(&shown) {
            // A sensible first target: 5 % of the source, within usual lowpoly sizes.
            self.low_params.target = ((source_tris / 20).clamp(500, 50_000)) as i32;
            self.target_for = Some(shown.clone());
        }

        // The sections read the workspace while they edit the plugin's parameters;
        // taking it out of the map for the frame keeps those borrows apart.
        let mut workspace = self.workspaces.remove(&key);

        // The tool that was asked for becomes active once painting is prepared.
        if let Some(wanted) = self.tool_wanted {
            if workspace.as_ref().is_some_and(|ws| ws.picker.is_some()) {
                self.tool = wanted;
                self.tool_wanted = None;
            }
        }
        let mut live = Live::default();
        if let (Some(ws), Some(viewport)) = (&mut workspace, ui.viewport()) {
            live = self.interact(ui, ws, &viewport);
        }

        let all = ui.button(tr(
            "Generate all (UV, then lowpoly)",
            "Alles erzeugen (UV, dann Lowpoly)",
        ));
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        ui.separator();
        self.source_section(ui, &shown, workspace.as_ref());
        ui.separator();
        let (tool, plane_seam) = self.seam_section(ui, workspace.as_mut());
        // The hotkeys take the same way as the buttons. Asked here and not in
        // `interact`: they have to work before anything was painted, when there is no
        // workspace or no ray-cast structure yet (seam on the mirror plane, then UVs).
        let tool = tool
            .or_else(|| hotkey_tool(|letter| ui.key_pressed(u32::from(letter), modifiers::NONE)));
        ui.separator();
        let uv = self.uv_section(ui, workspace.as_ref());
        ui.separator();
        let low = self.low_section(ui, workspace.as_ref(), source_tris);
        ui.separator();
        self.export_section(ui, workspace.as_ref());

        let mut prepare = false;
        if let Some(tool) = tool {
            let ready = workspace.as_ref().is_some_and(|ws| ws.picker.is_some());
            if needs_prepare(tool, ready) {
                self.tool_wanted = Some(tool);
                prepare = true;
            } else {
                self.tool = tool;
                self.drag = None;
                self.slice = None;
            }
        }
        self.update_overlay(ui, workspace.as_ref(), &live);
        if let Some(workspace) = workspace {
            self.workspaces.insert(key, workspace);
        }

        if prepare {
            self.request(ui, ACTION_PREPARE, has_workspace);
        } else if plane_seam {
            if selected_meshes(&scene).is_empty() {
                ui.notice(tr(
                    "Select a mesh first for the seam on the mirror plane",
                    "Für die Seam auf der Spiegelebene erst ein Mesh selektieren",
                ));
            } else {
                self.request(ui, ACTION_PLANE_SEAM, has_workspace);
            }
        } else if all {
            self.request(ui, ACTION_ALL, has_workspace);
        } else if uv {
            self.request(ui, ACTION_UV, has_workspace);
        } else if low {
            self.request(ui, ACTION_LOW, has_workspace);
        }
    }

    fn run(&mut self, action: u32, job: &Job) {
        match action {
            ACTION_EXPORT => self.export(job),
            ACTION_PREPARE => self.prepare(job),
            ACTION_PLANE_SEAM => self.plane_seam(job),
            _ => self.pipeline(action, job),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::shapes;

    #[test]
    fn numbers_are_readable() {
        assert_eq!(count(1_234_567), "1\u{2009}234\u{2009}567");
        assert_eq!(count(999), "999");
        assert_eq!(length(0.0012), "1.200 mm");
        assert_eq!(length(0.25), "25.00 cm");
        assert_eq!(length(f32::INFINITY), "—");
        assert_eq!(length(-0.0), "0 mm");
    }

    #[test]
    fn report_is_well_formed_json() {
        let mut ws = Workspace::new(
            Fingerprint {
                path: "C:\\a \"b\"\\rock.fbx".to_owned(),
                ..Fingerprint::default()
            },
            vec![shapes::sphere(24, 32, 0.02)],
            vec!["M".to_owned()],
        );
        let uv = UvParams {
            auto_complete: true,
            ..UvParams::default()
        };
        assert!(ws.build_uv(&uv, 0.0, &|_| true, &mut |_, _| true).is_ok());
        let low = LowParams {
            target: 300,
            max_error: 100.0,
            ..LowParams::default()
        };
        assert!(ws.build_low(&low, &|_| true, &mut |_, _| true).is_ok());
        let json = report_json(&ws);
        assert_eq!(json.matches("\"triangles\":").count(), 1);
        assert!(json.contains("\"source\": \"C:\\\\a \\\"b\\\"\\\\rock.fbx\""));
        // Balanced and without trailing commas — enough to catch format slips.
        assert_eq!(json.matches('{').count(), json.matches('}').count());
        assert!(!json.contains(",\n  }") && !json.contains(",\n}"));
    }

    #[test]
    fn export_name_follows_the_highpoly_and_never_overwrites() {
        let source = Path::new("D:\\assets\\Fish2_MP_ZB.fbx");
        let folder = Path::new("D:\\assets");
        let with = |existing: &[&str]| {
            let existing: Vec<PathBuf> = existing.iter().map(|name| folder.join(name)).collect();
            lowpoly_path(source, "fbx", &|path| existing.iter().any(|e| e == path))
        };
        assert_eq!(with(&[]), Some(folder.join("Fish2_MP_ZB_LP.fbx")));
        assert_eq!(
            with(&["Fish2_MP_ZB_LP.fbx"]),
            Some(folder.join("Fish2_MP_ZB_LP01.fbx"))
        );
        // The first free number, also when there is a hole further up.
        assert_eq!(
            with(&[
                "Fish2_MP_ZB_LP.fbx",
                "Fish2_MP_ZB_LP01.fbx",
                "Fish2_MP_ZB_LP02.fbx",
                "Fish2_MP_ZB_LP04.fbx"
            ]),
            Some(folder.join("Fish2_MP_ZB_LP03.fbx"))
        );
        // Another format has its own names; the report is named after the file.
        assert_eq!(
            lowpoly_path(source, "obj", &|path| path
                .extension()
                .is_some_and(|e| e == "fbx")),
            Some(folder.join("Fish2_MP_ZB_LP.obj"))
        );
        // Beyond 99 the number simply gets longer.
        let many = lowpoly_path(source, "fbx", &|path| {
            !path.to_string_lossy().ends_with("_LP100.fbx")
        });
        assert_eq!(many, Some(folder.join("Fish2_MP_ZB_LP100.fbx")));
        // Nothing to derive a name from: no path.
        assert_eq!(lowpoly_path(Path::new(""), "fbx", &|_| false), None);
    }

    #[test]
    fn hotkeys_take_the_way_of_the_buttons() {
        assert_eq!(hotkey_tool(|key| key == b'B'), Some(Tool::Brush));
        assert_eq!(hotkey_tool(|key| key == b'E'), Some(Tool::Eraser));
        assert_eq!(hotkey_tool(|key| key == b'S'), Some(Tool::Slice));
        assert!(needs_prepare(Tool::Slice, false));
        assert_eq!(hotkey_tool(|_| false), None);
        // After plane seam and pipeline there is a workspace but no picker: the tool
        // must not be dropped, it is prepared — the reported bug was B and E doing
        // nothing in that state.
        assert!(needs_prepare(Tool::Brush, false));
        assert!(needs_prepare(Tool::Eraser, false));
        assert!(!needs_prepare(Tool::Eraser, true));
        assert!(!needs_prepare(Tool::None, false));
    }

    /// Point 2 of the user's list: wherever a mirror axis can be chosen, Z is
    /// preselected.
    #[test]
    fn mirror_axis_defaults_to_z_everywhere() {
        assert_eq!(AXES[DEFAULT_AXIS as usize], "Z");
        assert_eq!(MirrorSettings::default().axis, DEFAULT_AXIS);
        assert_eq!(LowParams::default().mirror_axis, DEFAULT_AXIS);
        let plugin = SmartLodBatcher::default();
        assert_eq!(plugin.mirror.axis, 2);
        assert_eq!(plugin.low_params.mirror_axis, 2);
        // Both mirrors are off until asked for, and the plane goes through the mesh.
        assert!(!plugin.mirror.enabled && !plugin.low_params.mirror);
        assert_eq!(
            (plugin.mirror.plane, plugin.low_params.mirror_plane),
            (0, 0)
        );
    }

    /// Point 3 of the user's list: in mirror mode a slice makes the mirrored seam too,
    /// as one set of strokes for one undo step.
    #[test]
    fn slice_in_mirror_mode_cuts_both_sides() {
        let mut ws = Workspace::new(
            Fingerprint::default(),
            vec![shapes::sphere(48, 64, 0.0)],
            Vec::new(),
        );
        ws.picker = Picker::build(&ws.sources, &mut |_| true);
        // The camera looks down -Z at a unit sphere; 800 × 800 points.
        let camera = paint::tests::camera_at(4.0);
        let about_x = MirrorSettings {
            enabled: true,
            axis: 0,
            plane: 0,
        };
        let mirror = Some(about_x.plane(&ws));
        // An upright line left of the middle: a circle there and its image on the right.
        let (from, to) = ([330.0, 250.0], [330.0, 550.0]);
        let both = slice_strokes(&ws, &mirror, &camera, from, to, 0.02);
        assert_eq!(both.len(), 2);
        let side = |points: &[SurfacePoint]| points.iter().map(|p| p.position[0]).sum::<f32>();
        assert!(side(&both[0]) < 0.0 && side(&both[1]) > 0.0);
        assert_eq!(both[0].len(), both[1].len());
        // Without the mirror only the drawn side is cut.
        assert_eq!(slice_strokes(&ws, &None, &camera, from, to, 0.02).len(), 1);
        // A line down the middle lies on the mirror plane: it is its own image.
        let middle = slice_strokes(&ws, &mirror, &camera, [400.0, 250.0], [400.0, 550.0], 0.02);
        assert_eq!(middle.len(), 1);
        // All of it is one action on the canvas.
        assert!(ws.canvas.add_strokes(both, None));
        assert_eq!(ws.canvas.strokes().len(), 2);
        assert!(ws.canvas.undo());
        assert!(ws.canvas.strokes().is_empty());
        // Without the ray-cast structure there is nothing to cut.
        ws.picker = None;
        assert!(slice_strokes(&ws, &mirror, &camera, from, to, 0.02).is_empty());
    }

    #[test]
    fn brush_width_keys_step_within_the_slider_range() {
        let grown = step_width(1.0, true);
        assert!((grown - WIDTH_STEP).abs() < 1e-6);
        // Growing and shrinking are inverse steps.
        assert!((step_width(grown, false) - 1.0).abs() < 1e-6);
        assert_eq!(step_width(WIDTH_MAX, true), WIDTH_MAX);
        assert_eq!(step_width(9.5, true), WIDTH_MAX);
        assert_eq!(step_width(WIDTH_MIN, false), WIDTH_MIN);
    }

    #[test]
    fn mirror_plane_goes_through_the_chosen_middle() {
        let mut moved = shapes::sphere(8, 12, 0.0);
        for p in &mut moved.points {
            p[0] += 5.0;
        }
        let ws = Workspace::new(
            Fingerprint::default(),
            vec![shapes::sphere(8, 12, 0.0), moved],
            Vec::new(),
        );
        let settings = |plane| MirrorSettings {
            enabled: true,
            axis: 0,
            plane,
        };
        let per_mesh = settings(0).plane(&ws);
        assert!(per_mesh.offset(0).abs() < 1e-5 && (per_mesh.offset(1) - 5.0).abs() < 1e-5);
        assert!(!per_mesh.across_meshes);
        let scene = settings(1).plane(&ws);
        assert!((scene.offset(0) - 2.5).abs() < 1e-5 && (scene.offset(1) - 2.5).abs() < 1e-5);
        assert!(scene.across_meshes);
        assert_eq!(settings(2).plane(&ws).offset(1), 0.0);
        // The outline lies in the plane and spans the box in the other two axes.
        let outline = plane_outline(&per_mesh, 1, ws.bounds[1]);
        assert!(outline.iter().all(|c| (c[0] - 5.0).abs() < 1e-5));
        assert!((math::distance(outline[0], outline[2]) - 8.0f32.sqrt()).abs() < 1e-3);
    }

    #[test]
    fn overlay_helpers_emit_whole_lines() {
        let point = |x: f32| SurfacePoint {
            position: [x, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            mesh: 0,
            tri: 0,
        };
        let points = [point(0.0), point(1.0), point(2.0)];
        let mut out = Vec::new();
        polyline(&mut out, &points, 0.1, STROKE);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].position, [0.0, 0.1, 0.0]);
        // A seam is three lines one pixel apart, the middle one on the stroke itself.
        let mut wide = Vec::new();
        seam(&mut wide, &points, 0.01, 0.1);
        assert_eq!(wide.len(), 4 * STROKE_PIXELS);
        let across: Vec<f32> = wide.iter().step_by(4).map(|v| v.position[2]).collect();
        assert!((across[1]).abs() < 1e-6 && (across[0] + across[2]).abs() < 1e-6);
        assert!((across[0].abs() - 0.01).abs() < 1e-6);
        assert!(wide.iter().all(|v| v.color == STROKE));
        // Without a camera only the center line is left.
        let mut thin = Vec::new();
        seam(&mut thin, &points, 0.0, 0.1);
        assert_eq!(thin.len(), 4);
        // Small camera moves keep the step, a real zoom changes it.
        assert_eq!(zoom_step(0.0098), zoom_step(0.0102));
        assert_ne!(zoom_step(0.01), zoom_step(0.02));
        assert_eq!(zoom_step(0.0), None);
        assert_eq!(zoom_step(f32::NAN), None);
        band(&mut out, &points, 0.5, 0.0);
        assert_eq!(out.len(), 4 + 8);
        // The band runs half a width to either side of the center line.
        assert!(out[4..]
            .iter()
            .all(|v| (v.position[2].abs() - 0.5).abs() < 1e-6));
        ring(&mut out, &points[1], 0.25, 0.0, BRUSH);
        assert_eq!(out.len() % 2, 0);
        assert!(out[12..]
            .iter()
            .all(|v| (math::distance(v.position, [1.0, 0.0, 0.0]) - 0.25).abs() < 1e-5));
    }
}
